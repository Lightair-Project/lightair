//! The Studio's Scopes panel (docs/plans/scopes.md): the Editor's panel (waveform, parade,
//! vectorscope, histogram, all four), measuring the picture on air or, in Studio mode, the cued
//! one. The drawing is the Editor's (`editor::scopes::ScopesHost`); what's measured is the
//! compositor's own frame for the monitor, on the GPU, only while this panel is the tab shown
//! (`lightair_preview::Preview::set_scope_link`): at most 15 times a second, twice a second while
//! the picture is still, and the window draws again only when the scopes changed.

use std::time::Duration;

use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::StudioWindow;
use crate::editor::scopes::{ScopesHost, ScopesState};
use crate::ui::{self, tok};

/// Which picture is measured.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Source {
    /// What's on air (Studio mode's Program monitor; the stage when it isn't in Studio mode).
    Program,
    /// Studio mode's cued scene, as the stage shows it.
    Preview,
}

pub struct ScopesPanel {
    shell: WeakEntity<StudioWindow>,
    scopes: ScopesState,
    source: Source,
    /// The panel is the tab shown (so the measuring runs).
    active: bool,
    polling: bool,
    /// What the shell was last aimed at: the source and whether Studio mode was on.
    aimed: Option<(Source, bool)>,
    focus: FocusHandle,
    /// Watching the shell for Studio mode going on or off.
    watching: bool,
}

impl ScopesPanel {
    pub fn new(shell: WeakEntity<StudioWindow>, cx: &mut Context<Self>) -> Self {
        ScopesPanel {
            shell,
            scopes: ScopesState::new(),
            source: Source::Program,
            active: false,
            polling: false,
            aimed: None,
            focus: cx.focus_handle(),
            watching: false,
        }
    }

    pub(super) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.source != source {
            self.source = source;
            cx.notify();
        }
    }

    /// Points the monitors at this panel's link (or away from it).
    fn aim(&mut self, on: bool, cx: &mut Context<Self>) {
        let cue = self.shell.upgrade().is_some_and(|s| s.read(cx).cue_scenes);
        let aimed = on.then_some((self.source, cue));
        if self.aimed == aimed {
            return;
        }
        self.aimed = aimed;
        let (shell, link) = (self.shell.clone(), self.scopes.link.clone());
        let aim = aimed.map(|(source, _)| (link, source));
        cx.defer(move |cx| {
            if let Some(shell) = shell.upgrade() {
                shell.update(cx, |s, cx| s.aim_scopes(aim, cx));
            }
        });
    }

    /// Looks for new scopes while the panel is shown, and draws only when there are some.
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        self.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(66)).await;
                let keep = this.update(cx, |p, cx| {
                    if !p.active {
                        p.polling = false;
                        return false;
                    }
                    if p.scopes.has_news() {
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }
}

impl ScopesHost for ScopesPanel {
    fn scopes_state(&self) -> &ScopesState {
        &self.scopes
    }

    fn scopes_state_mut(&mut self) -> &mut ScopesState {
        &mut self.scopes
    }

    fn scopes_have_frames(&self) -> bool {
        true
    }

    fn scopes_own_header(&self) -> bool {
        true
    }

    fn scopes_asked(&mut self, _: &mut Context<Self>) {
        // (the monitors' frames keep coming: the next one is measured as asked)
    }
}

impl Render for ScopesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cue = self.shell.upgrade().is_some_and(|s| s.read(cx).cue_scenes);
        // drawn again when Studio mode goes on or off (the header differs), in any window
        if !self.watching
            && let Some(s) = self.shell.upgrade()
        {
            self.watching = true;
            let mut was = cue;
            cx.observe(&s, move |_, s, cx| {
                let now = s.read(cx).cue_scenes;
                if now != was {
                    was = now;
                    cx.notify();
                }
            })
            .detach();
        }
        // outside Studio mode there's only the picture on air
        if !cue {
            self.source = Source::Program;
        }
        // drawn: it's shown (the dock says so too, `set_active`, but not for every way of showing)
        self.active = true;
        self.poll(cx);
        self.aim(true, cx);
        let source = self.source;
        let dot = |colour: Hsla| div().flex_none().size(px(6.)).rounded_full().bg(colour);
        let choice =
            |id: &'static str, label: &'static str, colour: Hsla, on: bool, to: Source, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()).font_weight(FontWeight::SEMIBOLD))
                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text())))
                    .child(dot(colour))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.source = to;
                        cx.notify();
                    }))
            };
        // the picture measured: Program | Preview in Studio mode, "On air" otherwise (the row is
        // the same height either way)
        let which = if cue {
            div()
                .flex()
                .gap_0p5()
                .p_0p5()
                .rounded(px(6.))
                .border_1()
                .border_color(tok::border())
                .child(choice("scopes-program", "Program", tok::live(), source == Source::Program, Source::Program, cx))
                .child(choice("scopes-preview", "Preview", tok::ok(), source == Source::Preview, Source::Preview, cx))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .px_1()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text())
                .child(dot(tok::live()))
                .child("On air")
                .into_any_element()
        };
        let me = cx.entity().downgrade();
        let compact = self.scopes_compact();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(tok::bg_panel())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(36.))
                    .px_2()
                    .border_b_1()
                    .border_color(tok::border())
                    .child(which)
                    .child(div().flex_1())
                    .when(!compact, |d| d.child(self.scopes_all_button(cx)))
                    .child(self.scopes_more(me, cx)),
            )
            .child(div().relative().flex_1().min_h_0().child(self.scopes_pane_of(cx)))
    }
}

impl BasePanel for ScopesPanel {
    fn panel_name(&self) -> &'static str {
        "scopes"
    }

    /// The panel measures only while it's the tab shown.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active {
            self.poll(cx);
            cx.notify();
        } else {
            self.stop(cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.active = false;
        self.stop(cx);
    }
}

impl ScopesPanel {
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.scopes_deactivate(cx);
        self.aim(false, cx);
    }
}

impl Panel for ScopesPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::panel_title("activity", "Scopes")
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for ScopesPanel {}

impl Focusable for ScopesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
