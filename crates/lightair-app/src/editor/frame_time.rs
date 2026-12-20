//! Frame time in the Editor (docs/plans/editor-edit-model.md, E1-02): the playhead, steps and
//! edits on the canvas's frame grid (`lightair_render::timecode`: exact at 23.976, 29.97 and
//! 59.94), timecode in frames (`HH:MM:SS:FF`, `;` before the frames for drop frame), the frame
//! rate chip, and J/K/L shuttle (J back, L forward, each press doubling to 8×, K stops; K held
//! with J or L steps a frame, or plays at half speed while held).

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_render::timecode::{OFFERED, Rate};

use super::EditSession;
use super::commands::Cmd;
use crate::ui::{self, tok};

/// Shuttling: playing at a speed other than the player's own (back, faster, slower).
pub(super) struct Shuttle {
    /// Signed: −8…8, ½ for K with L.
    pub speed: f32,
    from: u64,
    since: std::time::Instant,
}

/// The fastest shuttle (each J or L press doubles the speed up to it).
const FASTEST: f32 = 8.0;

/// A small coloured label ("DF", "▶▶ 2×").
pub(super) fn pill(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(18.))
        .px(px(6.))
        .rounded(px(4.))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .bg(color.opacity(0.14))
        .child(text.into())
}

impl EditSession {
    /// The canvas shown's frame rate, exactly.
    pub(super) fn rate(&self) -> Rate {
        self.seq().map_or_else(Rate::default, |s| s.rate())
    }

    /// `ms` as the canvas's timecode.
    pub(super) fn tc(&self, ms: u64) -> String {
        match self.seq() {
            Some(s) => s.timecode(ms),
            None => Rate::default().timecode(ms, false),
        }
    }

    /// `ms` on the nearest frame's start.
    pub(super) fn on_frame(&self, ms: u64) -> u64 {
        self.rate().snap(ms)
    }

    /// The player's timecode: the playhead, the canvas's length, DF for drop frame, and the
    /// shuttle's speed while shuttling.
    pub(super) fn timecode_readout(&self, duration: Option<u64>) -> Div {
        let drop = self.seq().is_some_and(|s| s.drop_frame());
        div()
            .flex_none()
            .flex()
            .items_baseline()
            .gap_2()
            .font_family(crate::ui::MONO)
            .child(div().flex_none().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child(self.tc(self.playhead)))
            .children(duration.map(|d| div().flex_none().text_size(px(11.5)).text_color(tok::text_tertiary()).child(self.tc(d))))
            .when(drop, |d| d.child(pill("DF", tok::warn()).id("ed-df").tooltip(ui::tip("Drop frame: two frame numbers a minute are skipped (not in every tenth minute), so the timecode keeps to the clock"))))
            .children(self.shuttle_chip())
    }

    /// The chip naming the shuttle's speed, only while shuttling.
    fn shuttle_chip(&self) -> Option<AnyElement> {
        let s = self.shuttle.as_ref()?;
        if s.speed == 1.0 && self.playing.is_none() {
            return None;
        }
        let n = |v: f32| if v == 0.5 { "½".to_string() } else { format!("{}", v as u32) };
        let (label, color) = match s.speed {
            0.5 => ("K+L  ½×".to_string(), tok::warn()),
            -0.5 => ("K+J  ½×".to_string(), tok::warn()),
            v if v < 0.0 => (format!("{} {}×", if v == -1.0 { "◀" } else { "◀◀" }, n(-v)), tok::info()),
            v => (format!("{} {}×", if v == 1.0 { "▶" } else { "▶▶" }, n(v)), tok::ok()),
        };
        Some(
            pill(label, color)
                .font_family(crate::ui::MONO)
                .id("ed-shuttle")
                .tooltip(ui::tip("J plays backwards and L forwards; each extra press doubles the speed (up to 8×). K stops. Hold K and tap J or L to step a frame, or hold K with L for slow motion."))
                .into_any_element(),
        )
    }

    /// The viewer's one menu, labelled with the frame rate: the source viewer and false colour
    /// switched on and off, and the sequence's frame rate and timecode.
    pub(super) fn view_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (rate, drop) = self.seq().map_or((Rate::default(), false), |s| (s.rate(), s.drop_frame()));
        let label = if drop { format!("{rate} DF") } else { rate.label() };
        let me = cx.entity().downgrade();
        let (side_by_side, false_colour) = (self.src.side_by_side, self.scopes.link.false_colour());
        let mut offered: Vec<(Rate, bool)> = OFFERED.to_vec();
        // a rate the list doesn't hold (from footage, a script) shows first, as it is
        if !offered.iter().any(|(r, _)| *r == rate) {
            offered.insert(0, (rate, drop));
        }
        Button::new("ed-view-menu")
            .icon(ui::icon("sliders-horizontal"))
            .label(label)
            .xsmall()
            .ghost()
            .dropdown_caret(true)
            .tooltip("The viewer: the source viewer, false colour, frame rate and timecode")
            .dropdown_menu(move |menu, _, _| {
                let (a, b) = (me.clone(), me.clone());
                let mut menu = menu
                    .min_w(px(220.))
                    // beside the program, the source (double-click a clip in Media to open it; ⌥S swaps them)
                    .item(PopupMenuItem::new("Source viewer").checked(side_by_side).on_click(move |_, _, cx| {
                        if let Some(me) = a.upgrade() {
                            me.update(cx, |this, cx| {
                                this.src.side_by_side = !this.src.side_by_side;
                                cx.notify();
                            });
                        }
                    }))
                    // the program's brightness in bands; only the viewer changes, never an export
                    .item(PopupMenuItem::new("False colour").checked(false_colour).on_click(move |_, _, cx| {
                        if let Some(me) = b.upgrade() {
                            me.update(cx, |this, cx| this.set_false_colour(!false_colour, cx));
                        }
                    }))
                    .separator()
                    .label("Frame rate");
                for (r, d) in offered.iter().copied() {
                    let me = me.clone();
                    let name = match (r.can_drop(), d) {
                        (true, true) => format!("{r}    Drop frame"),
                        (true, false) => format!("{r}    Non-drop"),
                        _ => format!("{r}"),
                    };
                    menu = menu.item(PopupMenuItem::new(name).checked(r == rate && d == drop).on_click(
                        move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| this.change(|s| s.set_rate(r, d), cx));
                            }
                        },
                    ));
                }
                menu
            })
    }

    // ------------------------------------------------------------ J, K, L

    /// Whether `cmd` is one of the shuttle's.
    pub(super) fn is_shuttle(cmd: Cmd) -> bool {
        matches!(cmd, Cmd::ShuttleBack | Cmd::ShuttleStop | Cmd::ShuttleForward)
    }

    /// J, K or L pressed (`held`: the key repeating while held down).
    pub(super) fn shuttle_key(&mut self, cmd: Cmd, held: bool, cx: &mut Context<Self>) {
        // the source focused: L plays it, K stops it, J steps back
        if self.source_focused() {
            match cmd {
                Cmd::ShuttleForward if !held => self.source_play(cx),
                Cmd::ShuttleStop => self.source_stop(cx),
                Cmd::ShuttleBack => self.source_step(-1, cx),
                _ => {}
            }
            return;
        }
        let dir = match cmd {
            Cmd::ShuttleStop => {
                if !held {
                    self.k_held = true;
                    self.halt(cx);
                }
                return;
            }
            Cmd::ShuttleBack => -1.0,
            _ => 1.0,
        };
        if self.k_held {
            // K with J or L: a frame each tap; held, half speed until either comes up
            if held {
                if self.shuttle.as_ref().is_none_or(|s| s.speed != 0.5 * dir) {
                    self.shuttle_at(0.5 * dir, cx);
                }
            } else {
                self.step(dir as i64, cx);
            }
            return;
        }
        if held {
            return;
        }
        let now = match &self.shuttle {
            Some(s) => s.speed,
            None if self.playing.is_some() => 1.0,
            None => 0.0,
        };
        let next = if now * dir >= 1.0 { (now.abs() * 2.0).min(FASTEST) * dir } else { dir };
        self.shuttle_at(next, cx);
    }

    /// A key came up: K let go ends K's steps and its slow motion; J or L let go ends slow
    /// motion.
    pub(super) fn shuttle_key_up(&mut self, cmd: Cmd, cx: &mut Context<Self>) {
        let slow = self.shuttle.as_ref().is_some_and(|s| s.speed.abs() == 0.5);
        if cmd == Cmd::ShuttleStop {
            self.k_held = false;
        }
        if slow {
            self.halt(cx);
        }
    }

    /// Stops playing and shuttling (the playhead stays on its frame).
    pub(super) fn halt(&mut self, cx: &mut Context<Self>) {
        let was = self.shuttle.is_some() || self.playing.is_some();
        self.stop(cx);
        if was {
            self.playhead = self.on_frame(self.playhead);
            self.request(self.playhead);
        }
    }

    /// Plays at `speed` (1: the player's own play, with sound; otherwise the picture alone,
    /// each frame as the renderer can make it).
    fn shuttle_at(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.stop(cx);
        let end = self.seq().map_or(0, |s| s.duration_ms());
        if (speed > 0.0 && self.playhead >= end) || (speed < 0.0 && self.playhead == 0) {
            return;
        }
        if speed == 1.0 {
            self.play_with(true, cx);
            self.shuttle = Some(Shuttle { speed, from: self.playhead, since: std::time::Instant::now() });
            return;
        }
        self.shuttle = Some(Shuttle { speed, from: self.playhead, since: std::time::Instant::now() });
        self.shuttle_gen += 1;
        let generation = self.shuttle_gen;
        let frame = std::time::Duration::from_secs_f64(1.0 / self.rate().fps().clamp(1.0, 240.0));
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(frame).await;
                let go = this.update(cx, |this, cx| this.shuttle_tick(generation, cx)).unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The shuttle's next frame: the playhead where the speed has taken it (false: it ended).
    fn shuttle_tick(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if generation != self.shuttle_gen {
            return false;
        }
        let Some(s) = &self.shuttle else { return false };
        let end = self.seq().map_or(0, |s| s.duration_ms());
        let t = (s.from as f64 + s.speed as f64 * s.since.elapsed().as_secs_f64() * 1000.0).clamp(0.0, end as f64);
        let speed = s.speed;
        let t = self.rate().floor(t as u64);
        if t != self.playhead {
            self.playhead = t;
            self.request(t);
            cx.notify();
        }
        let ended = (speed < 0.0 && t == 0) || (speed > 0.0 && t >= self.rate().floor(end));
        if ended {
            self.shuttle = None;
            cx.notify();
        }
        !ended
    }
}
