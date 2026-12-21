//! Guests' own recordings, from the host's side: each guest's browser records them at full
//! quality while the show records, and sends it here (or to the host's storage). An overview of
//! everyone's (who's sending, who waits their turn, who sends after the show, who's done, and this
//! Mac's download) opens from Record's menu, a guest's Inspector and the raw recording's card;
//! after the show it says what's still coming and from whom; stopping the recording with uploads
//! coming warns once.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_host::guests::api::{Preset, Route};
use lightair_model::Source;

use super::inspector::{about, size};
use super::{Look, StudioWindow, avatar, preset_of, service, store};
use crate::ui::{self, tok};

/// The footer's "all here": not yet, coming, or since when.
#[derive(Clone, Copy, PartialEq)]
enum FooterDone {
    Never,
    Coming,
    Since(Instant),
}

thread_local! {
    static FOOTER_DONE: std::cell::RefCell<FooterDone> = const { std::cell::RefCell::new(FooterDone::Never) };
}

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
        super::SHOW_RECORDING.with(|r| r.set(now.is_some()));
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
        self.guests_ui.overview_from_footer = false;
        cx.notify();
    }

    /// The footer's readout of guests' recordings, while they're coming in or waiting: "Guests 2 of
    /// 4 · 72%" (amber while every one waits for the calls), then "Guests' files all here" for a
    /// few seconds, then gone. A click opens the overview. Its width eases as it changes.
    pub(in crate::shell) fn guests_footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let recs: Vec<Rec> = self.guest_recs(cx).into_iter().filter(|r| r.look.facts.upload.is_some()).collect();
        let n = recs.len();
        let done = recs.iter().filter(|r| r.done()).count();
        let (here, total) = recs.iter().filter_map(|r| r.look.facts.upload.as_ref()).fold((0u64, 0u64), |(h, t), u| {
            (h + if u.complete { u.total.max(u.here) } else { u.here }, t + u.total.max(u.here))
        });
        let coming = n > 0 && done < n;
        // all here: said for a few seconds, then gone
        let now = Instant::now();
        let all_here = FOOTER_DONE.with(|d| {
            let mut d = d.borrow_mut();
            match (coming, n > 0, *d) {
                (true, _, _) => {
                    *d = FooterDone::Coming;
                    false
                }
                (false, true, FooterDone::Coming) => {
                    *d = FooterDone::Since(now);
                    let me = cx.entity().downgrade();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor().timer(Duration::from_millis(5100)).await;
                        let _ = me.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                    true
                }
                (false, _, FooterDone::Since(t)) => t.elapsed() < Duration::from_secs(5),
                _ => false,
            }
        });
        let workspace = self.studio.read(cx).workspace().clone();
        let problems = super::row::problems(&workspace);
        // guests on the call now (their health is in the panel)
        let on_call = workspace
            .sources
            .values()
            .filter(|s| s.kind == super::KIND)
            .filter(|s| {
                matches!(Look::of(s).state, super::State::Live | super::State::Struggling | super::State::Reconnecting)
            })
            .count();
        let show = coming || all_here || !problems.is_empty() || on_call > 0;
        let paused = coming
            && recs
                .iter()
                .filter(|r| !r.done())
                .all(|r| r.look.facts.upload.as_ref().is_some_and(|u| u.state == "paused"));
        let colour = if problems.iter().any(|p| p.error) {
            tok::error()
        } else if !problems.is_empty() || paused {
            tok::warn()
        } else if all_here {
            tok::ok()
        } else {
            tok::text_secondary()
        };
        let at = self.guests_ui.footer.clone();
        let el = div()
            .id("guests-footer")
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(22.))
            .px_2()
            .rounded(px(5.))
            .cursor_pointer()
            .whitespace_nowrap()
            .hover(|d| d.bg(tok::bg_raised()))
            .text_color(colour)
            .child(
                ui::icon(if problems.iter().any(|p| p.error) {
                    "circle-x"
                } else if !problems.is_empty() {
                    "triangle-alert"
                } else if all_here {
                    "circle-check"
                } else if coming {
                    "upload"
                } else {
                    "users"
                })
                .size(px(12.))
                .text_color(colour),
            )
            // a problem first; else the uploads; else all here, for a moment
            .child(match problems.len() {
                1 => format!("Guest status · {}", problems[0].title),
                p if p > 1 => format!("Guest status · {p} problems"),
                _ if coming => {
                    let pct = if total > 0 { here as f64 * 100.0 / total as f64 } else { 0.0 };
                    format!("Guest status · {done} of {n} files · {pct:.0}%")
                }
                _ if all_here => "Guest status · all here".to_string(),
                _ => format!("Guest status · {on_call} on the call"),
            })
            .tooltip(ui::tip(if !problems.is_empty() {
                "What's wrong, and the fix"
            } else if paused {
                "Their recordings wait while the calls need the connection"
            } else {
                "Guests' own recordings, coming in"
            }))
            .child(canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .relative()
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_guest_recordings(cx);
                this.guests_ui.overview_from_footer = true;
            }));
        self.revealed("guests-footer", show, 0.0, false, false, el)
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
        let workspace = self.studio.read(cx).workspace().clone();
        let problems = super::row::problems(&workspace);
        // every guest with a link: their state and how their call is doing
        let guests: Vec<(lightair_model::Source, Look)> = workspace
            .sources
            .values()
            .filter(|s| s.kind == super::KIND)
            .map(|s| ((**s).clone(), Look::of(s)))
            .filter(|(_, l)| !matches!(l.state, super::State::NoLink | super::State::Ended))
            .collect();
        if recs.is_empty() && problems.is_empty() && guests.is_empty() {
            return None;
        }
        let here = recs.iter().filter(|r| r.done()).count();
        let storage = store::settings().dest() == store::Dest::R2 && super::storage_set();
        let after = self.guests_ui.recording.is_none() && recs.iter().any(|r| !r.done());
        let title = match (after, self.guests_still_coming(cx)) {
            (true, Some(t)) => t,
            _ => "Guests' recordings".into(),
        };
        let guest_rows: Vec<AnyElement> = guests
            .iter()
            .enumerate()
            .map(|(i, (s, l))| {
                let source = s.id;
                let health = match l
                    .facts
                    .stats
                    .filter(|_| matches!(l.state, super::State::Live | super::State::Struggling))
                {
                    Some(st) => {
                        let mut parts = Vec::new();
                        if st.height > 0 {
                            parts.push(if st.height >= 2160 { "4K".to_string() } else { format!("{}p", st.height) });
                        }
                        if st.rtt_ms > 0 {
                            parts.push(format!("{} ms", st.rtt_ms));
                        }
                        parts.push(format!("{:.1} % lost", st.loss * 100.0));
                        parts.push(match l.route() {
                            Route::Relayed => "relayed".into(),
                            Route::Router => "router".into(),
                            Route::Local => "this network".into(),
                            _ => "direct".into(),
                        });
                        parts.join(" · ")
                    }
                    None => l.line(),
                };
                let (word, colour) = match l.state {
                    super::State::Live => ("Good", tok::ok()),
                    super::State::Struggling => ("Struggling", tok::warn()),
                    super::State::Reconnecting => ("Reconnecting", tok::warn()),
                    super::State::Asking => ("Asking to join", tok::warn()),
                    super::State::CantConnect => ("Can't connect", tok::error()),
                    super::State::Joining => ("Joining", tok::text_tertiary()),
                    super::State::Left => ("Left", tok::text_tertiary()),
                    _ => ("Waiting", tok::text_tertiary()),
                };
                div()
                    .id(("guest-status-row", i))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .py_1()
                    .px_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_raised()))
                    .child(ui::icon("user").size(px(14.)).text_color(super::icon_colour(s)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(s.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .font_family(crate::ui::MONO)
                                    .text_color(tok::text_tertiary())
                                    .child(health),
                            ),
                    )
                    .child(div().flex_none().text_size(px(11.5)).text_color(colour).child(word))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.guests_ui.overview = false;
                        this.select_source_object(source, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let problem_rows: Vec<AnyElement> = problems
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let fix = match &p.fix {
                    super::row::Fix::AddRelay => {
                        Button::new(("guest-problem-fix", i)).label("Add a relay…").xsmall().outline().on_click(
                            cx.listener(|this, _, window, cx| {
                                this.guests_ui.overview = false;
                                this.open_connect_cloudflare(window, cx);
                            }),
                        )
                    }
                    super::row::Fix::Show(source) => {
                        let source = *source;
                        Button::new(("guest-problem-fix", i)).label("Show").xsmall().outline().on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.guests_ui.overview = false;
                                this.select_source_object(source, cx);
                            },
                        ))
                    }
                };
                div()
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .p_2()
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .child(
                        ui::icon(if p.error { "circle-x" } else { "triangle-alert" })
                            .size(px(14.))
                            .text_color(if p.error { tok::error() } else { tok::warn() })
                            .mt(px(1.)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(p.title.clone()))
                            .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child(p.detail.clone())),
                    )
                    .child(fix)
                    .into_any_element()
            })
            .collect();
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
        // under Record's control, or (opened from the footer) over the footer's readout
        let from_footer = self.guests_ui.overview_from_footer;
        let at = if from_footer { self.guests_ui.footer.get() } else { self.guests_ui.chip.get() };
        let (top, right) = match at {
            Some(b) if !from_footer => (Some(f32::from(b.origin.y + b.size.height) + 6.0), None),
            Some(_) => (None, None),
            None => (Some(52.0), Some(14.0)),
        };
        let bottom = at.filter(|_| from_footer).map(|_| 34.0);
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
                        .when_some(top, |d, t| d.top(px(t)))
                        .when_some(bottom, |d, b| d.bottom(px(b)))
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
                        // what's wrong first, each with its fix
                        .when(!problems.is_empty(), |d| {
                            d.child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child("Guest status"))
                                .children(problem_rows)
                                .when(!recs.is_empty() || !guests.is_empty(), |d| {
                                    d.child(div().h(px(1.)).bg(tok::border()))
                                })
                        })
                        // every guest: their state and their call's health
                        .when(!guests.is_empty(), |d| {
                            d.when(problems.is_empty(), |d| {
                                d.child(
                                    div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child("Guest status"),
                                )
                            })
                            .children(guest_rows)
                            .when(!recs.is_empty(), |d| d.child(div().h(px(1.)).bg(tok::border())))
                        })
                        .when(!recs.is_empty(), |d| {
                            d.child(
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
                        })
                        .when(after, |d| {
                            d.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_secondary())
                                    .child("Their pages must stay open. Edit meanwhile; their files fill in."),
                            )
                        })
                        .when(!recs.is_empty(), |d| {
                            d.child(rows).child(div().h(px(1.)).bg(tok::border())).child(footer)
                        }),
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
