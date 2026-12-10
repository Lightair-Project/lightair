//! Frames: a clip's picture inside a drawn phone, tablet, laptop, monitor, watch, browser
//! window or app window (lightair-render's `frames`). The Looks panel's Frames tab puts one on,
//! the inspector's Frame tab sets its finish, shadow, light or dark and address.

use super::grids::Look;
use super::*;
use lightair_render::sequence::{Clip, Frame, FrameKind, FrameShadow};

/// A frame's icon.
pub(super) fn frame_icon(kind: FrameKind) -> &'static str {
    match kind {
        FrameKind::Phone | FrameKind::PhonePlain => "smartphone",
        FrameKind::Tablet => "tablet",
        FrameKind::Laptop => "laptop",
        FrameKind::Monitor => "monitor",
        FrameKind::Watch => "watch",
        FrameKind::Browser => "globe",
        FrameKind::Window => "app-window",
    }
}

impl EditSession {
    /// Puts a frame of `kind` on `clips` (`None`: takes it off), keeping the finish, shadow and
    /// light or dark a clip's frame had.
    pub(super) fn put_frame(&mut self, kind: Option<FrameKind>, clips: &[Id], cx: &mut Context<Self>) {
        self.change(
            |s| {
                for id in clips {
                    let Some(c) = s.clip_mut(*id) else { continue };
                    c.frame = kind.map(|kind| match c.frame.take() {
                        Some(f) => Frame { kind, ..f },
                        None => Frame::new(kind),
                    });
                }
            },
            cx,
        );
        if kind.is_some() {
            self.tab = InspectorTab::Frame;
        }
    }

    /// A change to a clip's frame.
    fn set_frame(&mut self, clip: Id, f: impl FnOnce(&mut Frame), cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(fr) = s.clip_mut(clip).and_then(|c| c.frame.as_mut()) {
                    f(fr);
                }
            },
            cx,
        );
    }

    /// The Looks panel's Frames: None, the devices, the windows (each drawn around a sample
    /// picture by the renderer's own frames).
    pub(super) fn frames_tab(&self, query: &str, cols: usize, cx: &mut Context<Self>) -> Div {
        let current = self.picked_picture().map(|c| c.frame.as_ref().map(|f| f.kind));
        let shown = |name: &str, group: &str| {
            query.is_empty() || name.to_lowercase().contains(query) || group.to_lowercase().contains(query)
        };
        let mut body = div().flex().flex_col().gap_2();
        for (group, windows) in [("Devices", false), ("Windows", true)] {
            let kinds: Vec<(&'static str, FrameKind)> =
                FrameKind::ALL.iter().copied().filter(|(n, k)| k.is_window() == windows && shown(n, group)).collect();
            let none = !windows && shown("None", group);
            if kinds.is_empty() && !none {
                continue;
            }
            let mut grid = grids::cards(cols);
            if none {
                grid = grid.child(self.none_card(
                    "ed-frame-none",
                    current == Some(None),
                    |this, cx| this.apply_look(Look::Frame(None), Vec::new(), cx),
                    cx,
                ));
            }
            for (name, kind) in kinds {
                let mut sample = Frame::new(kind);
                sample.shadow = FrameShadow::Off;
                let picture = self.backgrounds.frame_picture(&sample, (320, 180));
                grid = grid.child(self.picture_card(
                    format!("ed-frame-{kind:?}"),
                    name,
                    picture,
                    current == Some(Some(kind)),
                    Some(Look::Frame(Some(kind))),
                    move |this, cx| this.apply_look(Look::Frame(Some(kind)), Vec::new(), cx),
                    cx,
                ));
            }
            body = body.child(grids::section_head(group, None)).child(grid);
        }
        self.kick_swatches(cx);
        body
    }

    /// The inspector's Frame tab, for a clip in a frame: which frame, its finish (devices) or
    /// light or dark and address (windows), its shadow, and Remove frame.
    pub(super) fn frame_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let Some(frame) = c.frame.clone() else { return body };
        let cid = c.id;
        let me = cx.entity().downgrade();
        let kind = Button::new("ed-frame-kind")
            .label(frame.kind.name())
            .icon(ui::icon(frame_icon(frame.kind)))
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (name, k) in FrameKind::ALL {
                    let me = me.clone();
                    let k = *k;
                    menu = menu.item(
                        PopupMenuItem::new(*name).icon(ui::icon(frame_icon(k))).checked(k == frame.kind).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| this.set_frame(cid, |f| f.kind = k, cx));
                            },
                        ),
                    );
                }
                menu
            });
        let remove = ui::icon_button("ed-frame-remove", "x", tok::text_secondary()).mb(px(-4.))
            .tooltip(ui::tip("Remove frame"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.put_frame(None, &[cid], cx);
                this.tab = InspectorTab::Video;
            }));
        let row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(56.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex_1().min_w_0().child(control))
        };
        let shadow = self.segmented(
            "ed-frame-shadow".into(),
            &[("Off", FrameShadow::Off), ("Soft", FrameShadow::Soft), ("Strong", FrameShadow::Strong)],
            frame.shadow,
            move |this, v, cx| this.set_frame(cid, |f| f.shadow = v, cx),
            cx,
        );
        let mut body = body
            .child(div().flex().items_end().gap_1().child(div().flex_1().child(label_hint("FRAME", "The picture fills the frame's screen; crop the clip to choose what shows. The frame moves, scales and animates with the clip."))).child(remove))
            .child(kind);
        if frame.kind.is_window() {
            let theme = self.segmented(
                "ed-frame-dark".into(),
                &[("Light", false), ("Dark", true)],
                frame.dark,
                move |this, v, cx| this.set_frame(cid, |f| f.dark = v, cx),
                cx,
            );
            body = body.child(row("Theme", theme.into_any_element()));
        } else {
            // the finishes, and a colour of one's own
            let mut finishes = div().flex().items_center().gap_1p5();
            let custom = !Frame::FINISHES.iter().any(|(_, c)| *c == frame.colour);
            for (n, (name, colour)) in Frame::FINISHES.iter().enumerate() {
                let (colour, on) = (*colour, frame.colour == *colour);
                finishes = finishes.child(
                    finish_dot(("ed-frame-fin", n), colour, on)
                        .tooltip(ui::tip(*name))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_frame(cid, |f| f.colour = colour, cx))),
                );
            }
            finishes = finishes.child(
                div()
                    .id("ed-frame-fin-own")
                    .size(px(22.))
                    .rounded_full()
                    .border_1()
                    .border_dashed()
                    .border_color(if custom { tok::text() } else { tok::text_tertiary() })
                    .when(custom, |d| d.bg(rgb(frame.colour)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(ui::tip("Your own colour"))
                    .when(!custom, |d| d.child(ui::icon("plus").size(px(12.)).text_color(tok::text_secondary())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.frame_colours = !this.frame_colours;
                        cx.notify();
                    })),
            );
            body = body.child(row("Finish", finishes.into_any_element()));
            if self.frame_colours || custom {
                body = body.child(self.swatches(
                    "ed-frame-own",
                    Some(frame.colour),
                    false,
                    move |this, c, cx| this.set_frame(cid, |f| f.colour = c.unwrap_or(0x1C1C1E), cx),
                    cx,
                ));
            }
        }
        body = body.child(row("Shadow", shadow.into_any_element()));
        if frame.kind == FrameKind::Browser {
            let field: AnyElement = match self.frame_address.as_ref().filter(|(id, _)| *id == cid) {
                Some((_, input)) => TextInput::new(input).small().into_any_element(),
                None => div()
                    .id("ed-frame-address")
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(tok::border_strong())
                    .cursor_text()
                    .text_size(px(12.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(if frame.address.is_empty() { tok::text_tertiary() } else { tok::text() })
                            .child(if frame.address.is_empty() { "Blank".to_string() } else { frame.address.clone() }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.edit_frame_address(cid, window, cx)))
                    .into_any_element(),
            };
            body = body.child(row("Address", field));
        }
        body
    }

    /// The browser frame's address being typed.
    fn edit_frame_address(&mut self, clip: Id, window: &mut Window, cx: &mut Context<Self>) {
        let now = self
            .seq()
            .and_then(|s| s.clip(clip))
            .and_then(|c| c.frame.as_ref())
            .map(|f| f.address.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Address"));
        input.update(cx, |s, cx| s.set_value(now, window, cx));
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let typed = input.read(cx).value().trim().to_string();
                this.frame_address = None;
                this.set_frame(clip, |f| f.address = typed, cx);
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.frame_address = Some((clip, input));
        cx.notify();
    }

    /// For the check driver: a frame of `kind` (by name) on the first video clip, its Frame tab
    /// shown; "off" takes it off.
    pub fn check_frame(&mut self, kind: &str, cx: &mut Context<Self>) {
        let first = self.seq().and_then(|s| {
            s.tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Video)
                .flat_map(|t| t.clips.iter())
                .find(|c| c.content.is_none() && !c.adjustment)
                .map(|c| c.id)
        });
        let Some(first) = first else { return };
        self.pick_only(Some(first));
        let (kind, dark) = match kind.trim().strip_suffix(" dark") {
            Some(k) => (k.trim(), true),
            None => (kind.trim(), false),
        };
        let k = FrameKind::ALL
            .iter()
            .find(|(n, k)| n.eq_ignore_ascii_case(kind) || format!("{k:?}").eq_ignore_ascii_case(kind))
            .map(|(_, k)| *k);
        self.put_frame(k, &[first], cx);
        if dark {
            self.set_frame(first, |f| f.dark = true, cx);
        }
        cx.notify();
    }
}

/// A finish's dot, ringed when it's the one.
fn finish_dot(id: impl Into<ElementId>, colour: u32, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(22.))
        .rounded_full()
        .p(px(2.))
        .border_2()
        .border_color(if on { tok::text() } else { rgba(0x00000000).into() })
        .cursor_pointer()
        .child(div().size_full().rounded_full().bg(rgb(colour)).border_1().border_color(tok::border()))
}
