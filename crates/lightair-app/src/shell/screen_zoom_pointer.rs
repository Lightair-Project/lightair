//! A screen capture's "Zoom and clicks" in Live's Inspector: the panel both Live and the Editor
//! use (`crate::zoom_clicks`) under its heading and switch, with what only live has (the Toggle
//! zoom's key, the badge by the pointer, what macOS must allow). The engine draws each screen by
//! its own look (`lightair_host::pointer`).

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Object, Scene, ScreenZoomPointer, Workspace};

use super::StudioWindow;
use crate::ui::{self, tok};
use crate::zoom_clicks::{self, Host, Subject};

const TITLE: &str = "Zoom and clicks";

impl Host for StudioWindow {
    fn zoom_clicks(&self) -> &zoom_clicks::State<Self> {
        &self.zoom_clicks
    }
}

impl StudioWindow {
    /// The section for `object`, a screen capture in `scene`.
    pub(super) fn zoom_clicks_section(
        &self,
        workspace: &Workspace,
        scene: &Scene,
        object: &Object,
        cx: &mut Context<Self>,
    ) -> Div {
        let (sid, oid) = (scene.id, object.id);
        let set = move |look| Command::SetScreenZoomPointer { scene: sid, object: Some(oid), screen: look };
        let on = object.screen.is_some();
        let now = object.screen.clone();
        let switch = ui::switch_small("zoom-clicks-on", on)
            .tooltip(ui::tip("Zooms this screen in where you click, and draws a bigger, smoother pointer with click effects on it, live. Kept for this screen in this scene."))
            .on_click(cx.listener(move |this, _, _, cx| {
                let look = this.zoom_clicks.flipped(oid, now.as_ref());
                this.exec(set(look), cx)
            }));
        let section = self.section(TITLE, Some(switch.into_any_element()), cx);
        let Some(look) = &object.screen else { return section };
        let subject = Subject {
            id: oid,
            look,
            cameras: zoom_clicks::cameras(workspace, scene),
            toggle: Some(self.follow_key(cx)),
            toggles: false,
            badge: true,
            live: true,
            keys_stay: false,
            pointer_more: None,
        };
        let change = Rc::new(move |this: &mut Self, look: ScreenZoomPointer, cx: &mut Context<Self>| {
            this.exec(set(Some(look)), cx)
        });
        let panel = zoom_clicks::panel(&self.zoom_clicks, subject, change, cx);
        if panel.settling {
            // its rows ease themselves: the section keeps to them rather than easing after them
            self.follow_section(TITLE);
        }
        section.child(panel.rows)
    }

    /// The Toggle zoom's key, chosen here (the next keys pressed; Esc cancels, as in Settings ›
    /// Shortcuts), and the way out while it has the screen zoomed in.
    fn follow_key(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::shortcuts::GlobalAction::FollowZoom;
        let keys = self
            .prefs
            .global_shortcuts
            .iter()
            .find(|h| h.action == FollowZoom)
            .map(|h| crate::shortcuts::display(&h.keys));
        let following = lightair_host::pointer::following();
        let capturing = self.shortcut_capture == Some(FollowZoom);
        let has = keys.is_some();
        let control = div()
            .flex()
            .items_center()
            .gap_1()
            .child(if capturing {
                div().min_w_0().truncate().text_size(px(11.)).text_color(tok::warn()).child("Press keys… (Esc cancels)")
            } else {
                div()
                    .min_w_0()
                    .truncate()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(tok::bg_raised())
                    .text_size(px(11.))
                    .font_family(ui::MONO)
                    .text_color(if has { tok::text() } else { tok::text_tertiary() })
                    .child(keys.unwrap_or_else(|| "No key".into()))
            })
            .when(!capturing, |d| {
                d.child(
                    Button::new("screen-follow-key")
                        .label(if has { "Change" } else { "Set" })
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.shortcut_capture = Some(FollowZoom);
                            this.shortcut_note = None;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        })),
                )
            })
            .when(capturing, |d| {
                d.child(Button::new("screen-follow-key-cancel").label("Cancel").xsmall().ghost().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.shortcut_capture = None;
                        cx.notify();
                    },
                )))
            })
            .when(has && !capturing, |d| {
                d.child(
                    Button::new("screen-follow-key-clear")
                        .icon(ui::icon("x"))
                        .xsmall()
                        .ghost()
                        .tooltip("No key")
                        .on_click(cx.listener(|this, _, _, cx| this.clear_shortcut(FollowZoom, cx))),
                )
            });
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(control)
            .when(following, |d| {
                d.child(Button::new("screen-follow-stop").label("Zoomed in · Out").xsmall().outline().on_click(
                    cx.listener(|_, _, _, cx| {
                        lightair_host::pointer::toggle_follow();
                        cx.notify();
                    }),
                ))
            })
            .children(
                self.shortcut_note
                    .clone()
                    .filter(|_| capturing || !has)
                    .map(|n| div().min_w_0().text_size(px(11.)).text_color(tok::warn()).child(n)),
            )
            .into_any_element()
    }
}
