//! The privacy cut (docs/plans/privacy-cut.md): one button or key cuts everything that is sent out
//! (streams, recordings, the virtual camera, NDI) to black or a slate scene, and back, while the
//! stage keeps the real picture under a red banner. The cut is not part of the document (never
//! saved, never in undo, never on at launch): it lives in `lightair_host::program::privacy`, where
//! the frames on their way to the outputs and the audio mix read it.

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use lightair_host::program::privacy::{self, Cut};
use lightair_model::{Id, Workspace};

use super::StudioWindow;
use crate::ui::{self, tok};

/// The popover's width.
const CARD_W: f32 = 280.;

/// The popover, as the main window keeps it.
#[derive(Default)]
pub(super) struct PrivacyUi {
    open: bool,
    /// When a click outside last closed it (that click on the caret mustn't open it again).
    closed: Option<Instant>,
}

impl StudioWindow {
    /// Whether the cut is on.
    pub(super) fn privacy_on(&self) -> bool {
        privacy::get().is_some()
    }

    /// The slate scene the options say: the one chosen, else the first named "Be right back"; none
    /// (black) when Show is Black or neither exists.
    pub(super) fn privacy_slate(&self, w: &Workspace) -> Option<Id> {
        let p = &self.prefs.privacy;
        if !p.slate {
            return None;
        }
        p.slate_scene
            .filter(|s| w.scene(*s).is_some())
            .or_else(|| w.scenes.iter().find(|s| s.name.trim().eq_ignore_ascii_case("be right back")).map(|s| s.id))
    }

    /// The keys that toggle it, as shown.
    fn privacy_keys(&self) -> String {
        let keys = self
            .prefs
            .global_shortcuts
            .iter()
            .find(|h| h.action == crate::shortcuts::GlobalAction::Privacy)
            .map_or(crate::shortcuts::PRIVACY_KEYS, |h| h.keys.as_str());
        crate::shortcuts::display(keys)
    }

    /// Turns the cut on or off (or applies the options again while it's on).
    pub(super) fn set_privacy(&mut self, on: bool, cx: &mut Context<Self>) {
        let w = self.studio.read(cx).workspace().clone();
        let cut = on.then(|| Cut { slate: self.privacy_slate(&w), mute: self.prefs.privacy.mute });
        let was = privacy::get();
        privacy::set(cut);
        if was != cut {
            self.studio.update(cx, |s, _| s.note_privacy());
        }
        if was.map(|c| c.mute) != cut.map(|c| c.mute) {
            self.studio.read(cx).engine().post(|s| s.reconciler.privacy_changed());
        }
        if was.is_some() != on {
            tracing::info!(on, "privacy cut");
        }
        cx.notify();
    }

    /// The key or the button.
    pub(super) fn toggle_privacy(&mut self, cx: &mut Context<Self>) {
        let on = !self.privacy_on();
        self.set_privacy(on, cx);
    }

    /// An option changed: saved, and applied at once while the cut is on.
    fn privacy_option(&mut self, change: impl FnOnce(&mut crate::prefs::PrivacyCut), cx: &mut Context<Self>) {
        change(&mut self.prefs.privacy);
        let _ = crate::prefs::save_to(&crate::prefs::path(), &self.prefs);
        if self.privacy_on() {
            self.set_privacy(true, cx);
        }
        cx.notify();
    }

    fn toggle_privacy_panel(&mut self, cx: &mut Context<Self>) {
        if self.privacy_ui.closed.take().is_some_and(|t| t.elapsed().as_millis() < 300) {
            return;
        }
        self.privacy_ui.open = !self.privacy_ui.open;
        cx.notify();
    }

    /// [shield Privacy | ⌄] in the title bar: outline while off; solid on-air red, "Privacy on",
    /// while the cut is on (its colour follows state in 120 ms; the cut itself is instant).
    pub(super) fn privacy_control(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::Selectable as _;
        let on = self.privacy_on();
        let now = Instant::now();
        let lit = ui::motion::remembered(&"privacy-on".into(), if on { 1.0 } else { 0.0 }, now);
        if lit.moving(now) {
            self.motion_frame.set(true);
        }
        let t = lit.value(now);
        let colour: Hsla = ui::motion::mix_color(tok::text(), gpui_kit::white(), t);
        let keys = self.privacy_keys();
        let tip = if on {
            format!("End the privacy cut ({keys})")
        } else {
            format!("Cut what is sent to black or a slate ({keys})")
        };
        let main = div()
            .id("privacy")
            .flex()
            .items_center()
            .gap_1p5()
            .h_full()
            .pl_2p5()
            .pr_2()
            .rounded_l(px(7.))
            .cursor_pointer()
            .when(t > 0.0, |d| d.bg(ui::motion::mix_color(tok::bg_panel(), tok::live(), t)))
            .when(t <= 0.0, |d| d.hover(|d| d.bg(tok::bg_selected())))
            .text_color(colour)
            .child(ui::icon("eye-off").size(px(15.)).text_color(colour))
            .when(!compact || on, |d| {
                d.child(div().flex_none().whitespace_nowrap().text_size(px(13.)).child(if on { "Privacy on" } else { "Privacy" }))
            })
            .tooltip(ui::tip(tip))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_privacy(cx)));
        let chevron = Button::new("privacy-menu")
            .icon(ui::icon("chevron-down"))
            .xsmall()
            .ghost()
            .selected(self.privacy_ui.open)
            .tooltip("What the cut sends, and the sound")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_privacy_panel(cx)));
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(30.))
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(ui::motion::mix_color(tok::border(), tok::live(), t))
            .child(main)
            .child(div().w(px(1.)).h(px(16.)).bg(ui::motion::mix_color(tok::border(), tok::live(), t)))
            .child(div().px_0p5().child(chevron))
            .children(self.privacy_panel(cx))
            .into_any_element()
    }

    /// The popover: Show (Black | Slate and which scene), Sound (Mute | Keep), Cut now.
    fn privacy_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.privacy_ui.open {
            return None;
        }
        let w = self.studio.read(cx).workspace().clone();
        let p = self.prefs.privacy.clone();
        let on = self.privacy_on();
        let slate = self.privacy_slate(&w);
        let slate_name = slate.and_then(|s| w.scene(s)).map_or_else(|| "Black".to_string(), |s| s.name.clone());
        let me = cx.entity().downgrade();

        let seg = |id: &'static str, items: [(&'static str, bool); 2], pick: [fn(&mut crate::prefs::PrivacyCut); 2]| {
            let mut row = div().flex().p(px(2.)).rounded(px(7.)).bg(tok::bg_panel()).border_1().border_color(tok::border());
            for (i, (label, chosen)) in items.into_iter().enumerate() {
                let set = pick[i];
                row = row.child(
                    div()
                        .id((id, i))
                        .flex_1()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if chosen { tok::text() } else { tok::text_secondary() })
                        .when(chosen, |d| d.bg(tok::bg_selected()))
                        .when(!chosen, |d| d.hover(|d| d.text_color(tok::text())))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.privacy_option(set, cx))),
                );
            }
            row
        };
        let line = |label: &'static str, tip: Option<&'static str>, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().flex_none().text_size(px(13.)).text_color(tok::text_secondary()).child(label))
                        .children(tip.map(|t| ui::info(SharedString::from(format!("privacy-{label}")), t))),
                )
                .child(div().w(px(140.)).child(control))
        };
        let show = seg(
            "privacy-show",
            [("Black", !p.slate), ("Slate", p.slate)],
            [|p| p.slate = false, |p| p.slate = true],
        );
        let sound = seg(
            "privacy-sound",
            [("Mute", p.mute), ("Keep", !p.mute)],
            [|p| p.mute = true, |p| p.mute = false],
        );
        let scenes: Vec<(Id, String)> = w.scenes.iter().map(|s| (s.id, s.name.clone())).collect();
        let slate_pick = Button::new("privacy-slate")
            .label(slate_name)
            .small()
            .outline()
            .dropdown_caret(true)
            .w_full()
            .disabled(!p.slate)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in scenes.clone() {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(slate == Some(id)).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.privacy_option(|p| p.slate_scene = Some(id), cx));
                        }
                    }));
                }
                menu
            });
        let keys = self.privacy_keys();
        let cut = Button::new("privacy-cut-now")
            .label(if on { "End privacy cut" } else { "Cut now" })
            .small()
            .w_full()
            .when(!on, |b| b.danger())
            .when(on, |b| b.outline())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_privacy(cx)));
        let card = div()
            .id("privacy-panel")
            .w(px(CARD_W))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border_strong())
            .shadow_lg()
            .text_color(tok::text())
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.privacy_ui.closed = Some(Instant::now());
                this.privacy_ui.open = false;
                cx.notify();
            }))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Privacy cut"))
            .child(line("Show", None, show.into_any_element()))
            .children(p.slate.then(|| div().w_full().child(slate_pick)))
            .child(line(
                "Sound",
                Some("Mute silences the microphones and everything else that is sent. Keep lets the sound go on, for a break with music."),
                sound.into_any_element(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(cut))
                    .child(div().flex_none().font_family(ui::MONO).text_size(px(11.)).text_color(tok::text_tertiary()).child(keys))
                    .child(ui::info(
                        "privacy-about",
                        "Cuts the picture of everything that is sent out (stream, recording, virtual camera) to black or a slate. Your own screen keeps showing the real picture, with a red banner. Press the key again to come back.",
                    )),
            );
        Some(
            div()
                .absolute()
                .top(px(36.))
                .right_0()
                .size_0()
                .child(deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1))
                .into_any_element(),
        )
    }

    /// Over the stage while the cut is on: a red border and a banner with a way out. Drawn over
    /// the stage, so nothing in the layout moves.
    pub(super) fn privacy_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cut = privacy::get()?;
        let said = format!(
            "PRIVACY ON · viewers see {} · sound {}",
            if cut.slate.is_some() { "the slate" } else { "black" },
            if cut.mute { "muted" } else { "playing" }
        );
        let end = div()
            .id("privacy-end")
            .flex()
            .items_center()
            .gap_2()
            .h(px(24.))
            .px_2p5()
            .rounded(px(5.))
            .bg(gpui_kit::white())
            .cursor_pointer()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tok::live())
            .hover(|d| d.opacity(0.9))
            .child("End privacy cut")
            .child(div().font_family(ui::MONO).text_size(px(11.)).child(self.privacy_keys()))
            .on_click(cx.listener(|this, _, _, cx| this.set_privacy(false, cx)));
        Some(
            div()
                .absolute()
                .inset_0()
                .border_3()
                .border_color(tok::live())
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .bg(tok::live())
                        .text_color(gpui_kit::white())
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().child(said))
                        .child(end),
                )
                .into_any_element(),
        )
    }
}
