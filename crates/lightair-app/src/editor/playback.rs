//! Playback quality and the dropped-frame readout (docs/plans/editor-media.md, E2-11 and E2-12).
//!
//! A button at the right of the player's controls sets how large the player's pictures are made
//! (Auto, Full, Half, Quarter; kept with the project). While playing, a chip counts the frames
//! the player skipped to keep up with the sound; it appears with the first dropped frame, stays
//! after stopping until the next Play, and is never drawn when nothing was dropped. Nothing here
//! draws at rest.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use lightair_render::media_facts::PlaybackQuality;

use super::*;

/// How far back the rate looks.
const WINDOW: Duration = Duration::from_secs(10);
/// Auto lowers the quality after this many drops within [`BURST`].
const AUTO_DROPS: usize = 3;
const BURST: Duration = Duration::from_secs(2);
/// Auto goes back up after this long without a drop at the lower quality.
const AUTO_CALM: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Playback {
    /// Frames dropped, and shown, since Play.
    pub dropped: u64,
    shown_total: u64,
    shown: VecDeque<Instant>,
    drops: VecDeque<Instant>,
    started: Option<Instant>,
    /// Where this play began, and the times the player drew a new picture (`LIGHTAIR_UI_FRAMES`).
    pub from: u64,
    pub seen: u64,
    last: Option<Instant>,
    /// Auto's own choice while it has lowered the quality (`None`: not lowered).
    pub auto: Option<PlaybackQuality>,
    lowered_at: Option<Instant>,
    /// The chip's popover, open at a point of the window.
    pub popover: Option<Point<Pixels>>,
}

impl Playback {
    /// A new play: the count starts again (Auto starts from full).
    pub fn reset(&mut self) {
        *self = Playback { popover: self.popover, ..Playback::default() };
        self.started = Some(Instant::now());
    }

    /// Reset count only (the popover's button).
    pub fn reset_count(&mut self) {
        let (auto, lowered_at, popover) = (self.auto, self.lowered_at, self.popover);
        *self = Playback { auto, lowered_at, popover, ..Playback::default() };
        self.started = Some(Instant::now());
    }

    pub fn shown_one(&mut self, now: Instant) {
        self.shown_total += 1;
        self.shown.push_back(now);
        self.last = Some(now);
        while self.shown.front().is_some_and(|t| now.duration_since(*t) > WINDOW) {
            self.shown.pop_front();
        }
    }

    /// A frame skipped. Whether Auto should lower the quality now.
    pub fn dropped_one(&mut self, now: Instant) -> bool {
        self.dropped += 1;
        self.drops.push_back(now);
        self.last = Some(now);
        while self.drops.front().is_some_and(|t| now.duration_since(*t) > WINDOW) {
            self.drops.pop_front();
        }
        self.drops.iter().filter(|t| now.duration_since(**t) <= BURST).count() >= AUTO_DROPS
    }

    /// Whether Auto, lowered, has had room long enough to go back up a step.
    pub fn calm(&self, now: Instant) -> bool {
        self.auto.is_some()
            && self.lowered_at.is_some_and(|t| now.duration_since(t) >= AUTO_CALM)
            && self.drops.back().is_none_or(|t| now.duration_since(*t) >= AUTO_CALM)
    }

    /// Auto's step (down or up): the quality now, and when.
    pub fn set_auto(&mut self, q: Option<PlaybackQuality>, now: Instant) {
        self.auto = q;
        self.lowered_at = Some(now);
        self.drops.clear();
    }

    /// Frames a second shown over the last ten seconds of this play (or less when it's shorter).
    fn rate(&self) -> f64 {
        let (Some(start), Some(end)) = (self.started, self.last) else { return 0.0 };
        let span = end.duration_since(start).min(WINDOW).as_secs_f64().max(0.5);
        self.shown.iter().filter(|t| end.duration_since(**t) <= WINDOW).count() as f64 / span
    }
}

/// "1,804".
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl EditSession {
    /// The project's playback quality.
    pub(super) fn quality(&self) -> PlaybackQuality {
        self.project.as_ref().map_or_else(PlaybackQuality::default, |p| p.playback_quality())
    }

    /// The share of the player's size pictures are made at now (Auto's own step when lowered).
    pub(super) fn quality_scale(&self) -> f32 {
        match (self.quality(), self.playback.auto) {
            (PlaybackQuality::Auto, Some(q)) => q.scale(),
            (q, _) => q.scale(),
        }
    }

    /// Chooses a quality: kept with the project, applied from the next frame.
    pub(super) fn set_quality(&mut self, q: PlaybackQuality, cx: &mut Context<Self>) {
        if self.read_only() {
            self.refuse_read_only(cx);
            return;
        }
        let Some(p) = self.project.as_mut() else { return };
        if p.playback_quality() == q {
            return;
        }
        p.set_playback_quality(q);
        self.model.commit();
        self.playback.auto = None;
        self.apply_quality(cx);
    }

    /// Hands the quality to the renderer; a play going on starts again from the playhead (the
    /// renderer takes a new size between plays), a still frame is made again.
    pub(super) fn apply_quality(&mut self, cx: &mut Context<Self>) {
        self.pending.lock().unwrap().scale = self.quality_scale();
        if self.playing.is_some() {
            let sound = self.speaker.is_some();
            self.stop(cx);
            self.play_with(sound, cx);
        } else {
            self.request(self.playhead);
        }
        cx.notify();
    }

    /// A play ended: the pictures due, made and drawn, in the log of a copy that counts them.
    pub(super) fn playback_note(&self) {
        if self.playing.is_none() || !crate::ui::motion::counting() {
            return;
        }
        let ms = self.playhead.saturating_sub(self.playback.from);
        let due = ms as f64 * self.seq().map_or(30.0, |s| s.fps) / 1000.0;
        tracing::info!(ms, due = due.round() as u64, made = self.playback.shown_total, dropped = self.playback.dropped, drawn = self.playback.seen, "Editor: played");
    }

    /// While playing: a frame was shown (Auto goes back up after a calm stretch).
    pub(super) fn playback_shown(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.playback.shown_one(now);
        if self.quality() == PlaybackQuality::Auto && self.playback.calm(now) {
            let up = self.playback.auto.and_then(|q| q.higher());
            self.playback.set_auto(up, now);
            self.apply_quality(cx);
        }
    }

    /// While playing: a frame was dropped (Auto lowers the quality while they keep dropping).
    pub(super) fn playback_dropped(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.playback.dropped_one(now) && self.quality() == PlaybackQuality::Auto {
            let now_q = self.playback.auto.unwrap_or(PlaybackQuality::Full);
            if let Some(lower) = now_q.lower() {
                self.playback.set_auto(Some(lower), now);
                self.apply_quality(cx);
            }
        }
    }

    /// The quality button and, when frames were dropped, the chip beside it.
    pub(super) fn playback_controls(&self, cx: &mut Context<Self>) -> Div {
        let q = self.quality();
        let shown = match (q, self.playback.auto) {
            (PlaybackQuality::Auto, Some(a)) => format!("Auto · {}", a.label()),
            _ => q.label().to_string(),
        };
        let me = cx.entity().downgrade();
        let button = Button::new("ed-quality")
            .icon(ui::icon("film"))
            .label(shown)
            .xsmall()
            .ghost()
            .dropdown_caret(true)
            .tooltip("Playback quality")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::element(|_, _| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .min_w(px(150.))
                        .text_color(tok::text_tertiary())
                        .child("Playback quality")
                        .child(ui::info("ed-quality-info", "Lower quality plays more smoothly. Auto lowers itself while frames drop and goes back up when there's room. Exports always use full quality."))
                }));
                for option in PlaybackQuality::ALL {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(option.label()).checked(option == q).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.set_quality(option, cx));
                        }
                    }));
                }
                menu
            });
        div()
            .flex()
            .items_center()
            .gap_1()
            .children((self.playback.dropped > 0).then(|| {
                div()
                    .id("ed-dropped")
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(20.))
                    .px_1p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::warn())
                    .bg(tok::warn().opacity(0.14))
                    .child(ui::icon("triangle-alert").size(px(11.)))
                    .child(format!("{} dropped", thousands(self.playback.dropped)))
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        this.playback.popover = if this.playback.popover.is_some() { None } else { Some(ev.position()) };
                        cx.notify();
                    }))
            }))
            .child(button)
    }

    /// The chip's popover (over every panel), when open.
    pub(super) fn playback_popover(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.playback.popover?;
        if self.playback.dropped == 0 {
            self.playback.popover = None;
            return None;
        }
        let total = self.playback.shown_total + self.playback.dropped;
        let fps = self.seq().map_or(30.0, |s| s.rate().fps());
        let rate = self.playback.rate().min(fps);
        let lower = self.quality() != PlaybackQuality::Auto && self.quality().lower().is_some();
        let card = div()
            .id("ed-dropped-popover")
            .occlude()
            .w(px(280.))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_size(px(12.))
            .text_color(tok::text())
            .child(div().font_weight(FontWeight::MEDIUM).child(format!("{} of {} frames dropped", thousands(self.playback.dropped), thousands(total))))
            .child(div().text_color(tok::text_secondary()).child(format!("Playing at {:.0} of {:.0} fps for the last 10 seconds.", rate, fps)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("ed-dropped-reset").label("Reset count").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| {
                        this.playback.reset_count();
                        this.playback.popover = None;
                        cx.notify();
                    })))
                    .children(lower.then(|| {
                        Button::new("ed-dropped-half").label(format!("Use {}", self.quality().lower().map_or("Half", |q| q.label()))).xsmall().primary().on_click(cx.listener(|this, _, _, cx| {
                            let next = this.quality().lower().unwrap_or(PlaybackQuality::Half);
                            this.playback.popover = None;
                            this.set_quality(next, cx);
                        }))
                    })),
            );
        Some(
            div()
                .absolute()
                .size_0()
                .child(deferred(anchored().position(at).anchor(Anchor::BottomRight).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2))
                .into_any_element(),
        )
    }
}
