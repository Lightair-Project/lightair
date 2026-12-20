//! The scene Inspector's "Screen zoom & pointer" (docs/plans/screen-studio.md, live): how the
//! scene's screen captures zoom (in to a click, or always following the pointer), and how the
//! pointer and clicks are drawn on them. The engine puts it on every screen capture in the
//! scene (`lightair_host::cursor`).

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Workspace, Scene, ScreenZoomPointer};

use super::StudioWindow;
use crate::ui::{self, tok};

fn label(text: &'static str) -> Div {
    div().w(px(76.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(text)
}

fn row(name: &'static str, control: impl IntoElement) -> Div {
    div().flex().items_center().gap_2().child(label(name)).child(div().flex_1().min_w_0().child(control))
}

fn slider_row(name: &'static str, slider: Slider, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(label(name))
        .child(div().flex_1().child(slider))
        .child(div().w(px(40.)).text_right().text_size(px(11.)).font_family(crate::ui::MONO).text_color(tok::text_tertiary()).child(value))
}

/// A label with its description on hover (an ⓘ beside it).
fn tip_row(name: &'static str, tip: &'static str, control: impl IntoElement) -> Div {
    let name_tip = div().w(px(76.)).flex_none().flex().items_center().gap_1().child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(name)).child(ui::info(name, tip));
    div().flex().items_center().gap_2().child(name_tip).child(div().flex_1().min_w_0().child(control))
}

/// A part's heading ("ZOOM"), with what its choice does on hover.
fn heading(text: &'static str, tip: &'static str) -> Div {
    div()
        .pt_2()
        .flex()
        .items_center()
        .gap_1()
        .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(text))
        .child(ui::info(text, tip))
}

/// Whether macOS lets Lightair see clicks (Input Monitoring), kept for drawing.
static CAN_LISTEN: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(1), |_| lightair_platform::input::can_listen());

/// Whether Lightair has Accessibility (to tell a text field from other keys), kept for drawing.
static TEXT_FOCUS_ALLOWED: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(1), |_| lightair_host::text_focus::allowed());

/// The fastest refresh rate of the displays (Hz; 0 when none is known), looked at again at most
/// every 10 s (a display plugged in or its rate changed).
fn fastest_display_hz() -> f64 {
    static SEEN: std::sync::Mutex<Option<(std::time::Instant, f64)>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, hz)) = *seen
        && at.elapsed() < std::time::Duration::from_secs(10)
    {
        return hz;
    }
    let hz = crate::setup::displays().iter().filter_map(|d| d.hz).fold(0.0, f64::max);
    *seen = Some((std::time::Instant::now(), hz));
    hz
}

fn note(text: &'static str) -> Div {
    // (min_w_0: in a row, it wraps instead of running past the edge)
    div().min_w_0().text_size(px(11.)).text_color(tok::text_tertiary()).child(text)
}

impl StudioWindow {
    /// The section, for `scene`.
    pub(super) fn screen_zoom_pointer_section(&self, workspace: &Workspace, scene: &Scene, cx: &mut Context<Self>) -> Div {
        let sid = scene.id;
        let on = scene.screen.is_some();
        let look = scene.screen.unwrap_or_default();
        let set = move |l: ScreenZoomPointer| Command::SetScreenZoomPointer { scene: sid, screen: Some(l) };
        let toggle = super::settings::switch("screen-look-on", on)
            .tooltip(ui::tip("Zoom in where you click and draw a bigger, smoother pointer with click effects on this scene's screen, live, as Screen Studio does."))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.exec(Command::SetScreenZoomPointer { scene: sid, screen: if on { None } else { Some(ScreenZoomPointer::default()) } }, cx)
            }));
        let mut body = self.section("Screen zoom & pointer", Some(toggle.into_any_element()), cx);
        let screens = scene
            .objects
            .iter()
            .filter_map(|l| l.source.and_then(|i| workspace.sources.get(&i)))
            .filter(|i| i.kind == lightair_model::kinds::SCREEN)
            .count();
        if !on {
            return body;
        }
        if screens == 0 {
            body = body.child(note("Add a screen to this scene: it zooms and draws the pointer there."));
        }
        // clicks (for the zoom and their effects) need the OS to let Lightair see them
        let wants_clicks = look.zoom == ScreenZoomPointer::ZOOM_CLICKS || (look.pointer_drawn && !look.pointer_hidden && look.clicks > 0);
        if wants_clicks && !CAN_LISTEN.get() {
            body = body.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .child(div().flex_none().pt(px(1.)).child(ui::icon("info").size(px(14.)).text_color(tok::text_secondary())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap_2()
                            .child(note("Clicks need Input Monitoring for Lightair. Until it's on, zooms don't follow clicks and clicks aren't drawn."))
                            .child(
                                // asks macOS (which lists Lightair in the pane, off), then shows
                                // the pane to turn it on there
                                Button::new("screen-input-monitoring")
                                    .label("Allow in Settings…")
                                    .icon(ui::icon("external-link"))
                                    .xsmall()
                                    .outline()
                                    .on_click(|_, _, _| {
                                        if !lightair_platform::input::request_listen() {
                                            lightair_platform::input::open_input_monitoring_settings();
                                        }
                                    }),
                            )
                            .child(note("Switch Lightair on in the list. macOS may ask you to quit and reopen it.")),
                    ),
            );
        }
        // ---- zoom
        body = body
            .child(heading(
                "ZOOM",
                match look.zoom {
                    ScreenZoomPointer::ZOOM_CLICKS => "On clicks: zooms in where you click (and, when typing, where you clicked last) and follows the pointer, then back out once you stop.",
                    ScreenZoomPointer::ZOOM_TOGGLE => "Toggle: press the key to zoom in and follow the pointer; press it again to zoom back out. Clicks don't zoom.",
                    ScreenZoomPointer::ZOOM_ALWAYS => "Always: zoomed in, the view following the pointer.",
                    _ => "Off: the screen as it is. On clicks zooms in where you click; Always stays in, following the pointer; Toggle follows while a key has it on.",
                },
            ))
            .child(self.segmented(
                "screen-zoom",
                vec![
                    ("Off", set(ScreenZoomPointer { zoom: ScreenZoomPointer::ZOOM_OFF, ..look }), look.zoom == ScreenZoomPointer::ZOOM_OFF),
                    ("On clicks", set(ScreenZoomPointer { zoom: ScreenZoomPointer::ZOOM_CLICKS, ..look }), look.zoom == ScreenZoomPointer::ZOOM_CLICKS),
                    ("Always", set(ScreenZoomPointer { zoom: ScreenZoomPointer::ZOOM_ALWAYS, ..look }), look.zoom == ScreenZoomPointer::ZOOM_ALWAYS),
                    ("Toggle", set(ScreenZoomPointer { zoom: ScreenZoomPointer::ZOOM_TOGGLE, ..look }), look.zoom == ScreenZoomPointer::ZOOM_TOGGLE),
                ],
                cx,
            ));
        if look.zoom != ScreenZoomPointer::ZOOM_OFF {
            let scales: Vec<(&'static str, Command, bool)> = [("1.5×", 1.5f32), ("2×", 2.0), ("2.5×", 2.5), ("3×", 3.0)]
                .into_iter()
                .map(|(n, v)| (n, set(ScreenZoomPointer { zoom_scale: v, ..look }), (look.zoom_scale - v).abs() < 0.01))
                .collect();
            body = body.child(row("How far", self.segmented("screen-zoom-scale", scales, cx)));
            // toggle: on clicks while the key hasn't turned following on
            if look.zoom == ScreenZoomPointer::ZOOM_CLICKS || look.zoom == ScreenZoomPointer::ZOOM_TOGGLE {
                let s = self.slider(format!("screen-hold:{sid}"), (0.5, 8.0, 0.25), look.zoom_hold_s, move |v| set(ScreenZoomPointer { zoom_hold_s: v, ..look }), cx);
                body = body.child(slider_row("Stays in", s, format!("{:.1} s", look.zoom_hold_s)));
                let typing = super::settings::switch("screen-zoom-typing", look.zoom_typing)
                    .on_click(cx.listener(move |this, _, _, cx| this.exec(set(ScreenZoomPointer { zoom_typing: !look.zoom_typing, ..look }), cx)));
                body = body.child(tip_row("Typing", "Typing into a text field zooms in too, at its caret, and stays in while the keys keep coming. Keys pressed anywhere else don't.", div().flex().child(typing)));
                // telling a text field from other keys needs Accessibility
                if look.zoom_typing && !TEXT_FOCUS_ALLOWED.get() {
                    body = body.child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .p_2()
                            .rounded(px(6.))
                            .bg(tok::bg_raised())
                            .child(div().flex_none().pt(px(1.)).child(ui::icon("info").size(px(14.)).text_color(tok::text_secondary())))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .gap_2()
                                    .child(note("To zoom only when you type into a text field, Lightair needs Accessibility. Until it's on, any key zooms in."))
                                    .child(
                                        Button::new("screen-accessibility")
                                            .label("Allow in Settings…")
                                            .icon(ui::icon("external-link"))
                                            .xsmall()
                                            .outline()
                                            .on_click(|_, _, _| lightair_host::text_focus::ask()),
                                    ),
                            ),
                    );
                }
            }
            body = body.child(row(
                "Motion",
                self.segmented(
                    "screen-zoom-motion",
                    vec![
                        ("Focused", set(ScreenZoomPointer { zoom_motion: 0.15, ..look }), look.zoom_motion < 0.34),
                        ("Balanced", set(ScreenZoomPointer { zoom_motion: 0.5, ..look }), (0.34..0.67).contains(&look.zoom_motion)),
                        ("Smooth", set(ScreenZoomPointer { zoom_motion: 0.85, ..look }), look.zoom_motion >= 0.67),
                    ],
                    cx,
                ),
            ));
            let badge = super::settings::switch("screen-zoom-badge", look.zoom_badge)
                .on_click(cx.listener(move |this, _, _, cx| this.exec(set(ScreenZoomPointer { zoom_badge: !look.zoom_badge, ..look }), cx)));
            body = body.child(tip_row("Badge", "While viewers see the zoom, a badge by your pointer says so. Only you see it: it's never in the picture.", div().flex().child(badge)));

        }
        // ---- toggle: its key, and whether it's in now
        if look.zoom == ScreenZoomPointer::ZOOM_TOGGLE {
            use crate::shortcuts::GlobalAction::FollowZoom;
            let keys = self.prefs.global_shortcuts.iter().find(|h| h.action == FollowZoom).map(|h| crate::shortcuts::display(&h.keys));
            let following = lightair_host::pointer::following();
            // the keys are chosen here: the next keys pressed (Esc cancels), as in Settings › Shortcuts
            let capturing = self.shortcut_capture == Some(FollowZoom);
            let control = div()
                .flex()
                .items_center()
                .gap_1()
                .child(if capturing {
                    div().min_w_0().text_size(px(11.)).text_color(tok::warn()).child("Press keys… (Esc cancels)")
                } else {
                    div()
                        .min_w_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(tok::bg_raised())
                        .text_size(px(11.))
                        .font_family(crate::ui::MONO)
                        .text_color(if keys.is_some() { tok::text() } else { tok::text_tertiary() })
                        .child(keys.clone().unwrap_or_else(|| "No key".into()))
                })
                .when(!capturing, |d| {
                    d.child(
                        Button::new("screen-follow-key")
                            .label(if keys.is_some() { "Change" } else { "Set" })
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
                    d.child(
                        Button::new("screen-follow-key-cancel")
                            .label("Cancel")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.shortcut_capture = None;
                                cx.notify();
                            })),
                    )
                })
                .when(keys.is_some() && !capturing, |d| {
                    d.child(
                        Button::new("screen-follow-key-clear")
                            .icon(ui::icon("x"))
                            .xsmall()
                            .ghost()
                            .tooltip("No key")
                            .on_click(cx.listener(|this, _, _, cx| this.clear_shortcut(FollowZoom, cx))),
                    )
                })
                .child(div().flex_1())
                .when(following, |d| {
                    d.child(
                        Button::new("screen-follow-stop")
                            .label("Zoomed in · Out")
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|_, _, _, cx| {
                                lightair_host::pointer::toggle_follow();
                                cx.notify();
                            })),
                    )
                });
            body = body.child(row("Key", control));
            if let Some(n) = self.shortcut_note.clone().filter(|_| capturing || keys.is_none()) {
                body = body.child(div().min_w_0().text_size(px(11.)).text_color(tok::warn()).child(n));
            }
        }
        // ---- pointer
        body = body
            .child(heading("POINTER", "As captured: the capture's own pointer. Drawn: Lightair draws it, bigger, smoother and styled. Hidden: no pointer on the screen, and no clicks drawn."))
            .child(self.segmented(
                "screen-cursor",
                vec![
                    ("As captured", set(ScreenZoomPointer { pointer_drawn: false, pointer_hidden: false, ..look }), !look.pointer_drawn && !look.pointer_hidden),
                    ("Drawn", set(ScreenZoomPointer { pointer_drawn: true, pointer_hidden: false, ..look }), look.pointer_drawn && !look.pointer_hidden),
                    ("Hidden", set(ScreenZoomPointer { pointer_hidden: true, ..look }), look.pointer_hidden),
                ],
                cx,
            ));
        if look.pointer_drawn && !look.pointer_hidden {
            let style = self.segmented(
                "screen-cursor-style",
                vec![
                    ("Pointer", set(ScreenZoomPointer { pointer_style: 0, ..look }), look.pointer_style == 0),
                    ("Dot", set(ScreenZoomPointer { pointer_style: 1, ..look }), look.pointer_style == 1),
                    ("Ring", set(ScreenZoomPointer { pointer_style: 2, ..look }), look.pointer_style == 2),
                ],
                cx,
            );
            let size = self.slider(format!("screen-size:{sid}"), (0.5, 4.0, 0.1), look.pointer_size, move |v| set(ScreenZoomPointer { pointer_size: v, ..look }), cx);
            let smooth = self.slider(format!("screen-smooth:{sid}"), (0.0, 1.0, 0.05), look.pointer_smoothing, move |v| set(ScreenZoomPointer { pointer_smoothing: v, ..look }), cx);
            let idle = self.slider(format!("screen-idle:{sid}"), (0.0, 10.0, 0.5), look.pointer_idle_s, move |v| set(ScreenZoomPointer { pointer_idle_s: v, ..look }), cx);
            let tilt = super::settings::switch("screen-tilt", look.pointer_tilt).on_click(cx.listener(move |this, _, _, cx| this.exec(set(ScreenZoomPointer { pointer_tilt: !look.pointer_tilt, ..look }), cx)));
            let current = look.pointer_color.rgb_u32();
            let mut swatches = div().flex().flex_wrap().gap_1p5();
            for (i, &rgb) in super::object_props::PALETTE.iter().enumerate() {
                let cmd = set(ScreenZoomPointer { pointer_color: lightair_model::Colour::rgb(rgb), ..look });
                swatches = swatches.child(
                    div()
                        .id(("screen-colour", i))
                        .size(px(20.))
                        .rounded(px(5.))
                        .border_2()
                        .border_color(if current == rgb { tok::accent_primary() } else { tok::border() })
                        .bg(rgb_colour(rgb))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                );
            }
            body = body
                .child(row("Look", style))
                .child(slider_row("Size", size, format!("{:.1}×", look.pointer_size)))
                .child(slider_row("Smoothing", smooth, format!("{:.0}%", look.pointer_smoothing * 100.0)))
                .child(slider_row("Hide when still", idle, if look.pointer_idle_s <= 0.0 { "never".into() } else { format!("{:.1} s", look.pointer_idle_s) }))
                .child(row("Tilt moving", div().flex().child(tilt)))
                .child(row("Colour", swatches))
                // ---- clicks
                .child(heading("CLICKS", "How a click shows: a circle under the pointer, or a ripple."))
                .child(self.segmented(
                    "screen-clicks",
                    vec![
                        ("None", set(ScreenZoomPointer { clicks: 0, ..look }), look.clicks == 0),
                        ("Circle", set(ScreenZoomPointer { clicks: 1, ..look }), look.clicks == 1),
                        ("Ripple", set(ScreenZoomPointer { clicks: 2, ..look }), look.clicks == 2),
                    ],
                    cx,
                ));
        }
        let keep = look.camera_background;
        let canvas_fps = workspace.primary_canvas().fps();
        body.child(self.keys_part(look, set, cx))
            .child(self.click_sound_part(look, set, cx))
            .child(self.frame_rate_part(look, canvas_fps, set, cx))
            // ---- camera
            .child(heading("CAMERA", "How a take records its camera."))
            .child(tip_row(
                "Background",
                "Keeps the camera's background blur or removal in the take, so it can be changed in the Editor. Off records the camera as it is.",
                div().flex().child(
                    super::settings::switch("screen-camera-background", keep).on_click(cx.listener(move |this, _, _, cx| {
                        this.exec(set(ScreenZoomPointer { camera_background: !keep, ..look }), cx)
                    })),
                ),
            ))
    }

    /// FRAME RATE: how often a take records the screen (docs/plans/screen-studio-leftovers.md, SS3-2):
    /// the canvas's rate, or 30, 60 or 120 (120 only where a display shows 120).
    fn frame_rate_part(&self, look: ScreenZoomPointer, canvas_fps: f64, set: impl Fn(ScreenZoomPointer) -> Command + Copy + 'static, cx: &mut Context<Self>) -> Div {
        let r = look.record_fps;
        let canvas: &'static str = match canvas_fps.round() as u32 {
            24 => "Canvas · 24",
            25 => "Canvas · 25",
            30 => "Canvas · 30",
            50 => "Canvas · 50",
            60 => "Canvas · 60",
            100 => "Canvas · 100",
            120 => "Canvas · 120",
            _ => "Canvas",
        };
        let fastest = fastest_display_hz();
        let can_120 = fastest >= 119.0 || r == 120;
        let mut options = vec![
            (canvas, set(ScreenZoomPointer { record_fps: 0, ..look }), r == 0),
            ("30", set(ScreenZoomPointer { record_fps: 30, ..look }), r == 30),
            ("60", set(ScreenZoomPointer { record_fps: 60, ..look }), r == 60),
        ];
        if can_120 {
            options.push(("120", set(ScreenZoomPointer { record_fps: 120, ..look }), r == 120));
        }
        let mut part = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(
                "FRAME RATE",
                "How often the screen is recorded. Canvas follows the canvas's rate. 120 needs a 120 Hz display and makes bigger files and more work for the Mac. Cameras record at their own rate.",
            ))
            .child(self.segmented("screen-record-fps", options, cx));
        if !can_120 && fastest > 0.0 {
            part = part.child(
                div()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(tok::warn())
                    .child(format!("This display runs at {:.0} Hz, so 120 isn't offered.", fastest)),
            );
        }
        part
    }

    /// CLICK SOUNDS: a soft sound at each click, kept with the take (docs/plans/screen-studio-leftovers.md).
    fn click_sound_part(&self, look: ScreenZoomPointer, set: impl Fn(ScreenZoomPointer) -> Command + Copy + 'static, cx: &mut Context<Self>) -> Div {
        use lightair_model::{ClickKind, ClickSound};
        let c = look.click_sound;
        let with = move |click_sound: ClickSound| set(ScreenZoomPointer { click_sound, ..look });
        let on = super::settings::switch("screen-click-sound-on", c.on)
            .on_click(cx.listener(move |this, _, _, cx| this.exec(with(ClickSound { on: !c.on, ..c }), cx)));
        let part = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("CLICK SOUNDS", "A sound at each mouse click, mixed in when the take plays or exports. It is not written into the take's files."))
            .child(tip_row("Play on click", "Plays a soft click sound at each mouse click in the take. Hide the pointer for a stretch (Pointer lane) to silence it there.", div().flex().child(on)));
        if !c.on {
            return part;
        }
        let kinds = self.segmented(
            "screen-click-sound-kind",
            ClickKind::ALL.iter().map(|k| (k.name(), with(ClickSound { kind: *k, ..c }), c.kind == *k)).collect(),
            cx,
        );
        let kind = c.kind;
        let volume = c.volume;
        let play = Button::new("screen-click-sound-play")
            .icon(ui::icon("play"))
            .ghost()
            .xsmall()
            .tooltip("Play this sound")
            .on_click(cx.listener(move |_, _, _, _| lightair_render::clicks::preview(kind, volume)));
        let vol = self.slider("screen-click-sound-volume".to_string(), (0.0, 1.0, 0.05), c.volume, move |v| with(ClickSound { volume: v, ..c }), cx);
        part.child(tip_row("Sound", "Soft is a low thump, Tick is short and dry, Key is a press and its release, Pop is a bubble.", div().flex().items_center().gap_1().child(div().flex_1().child(kinds)).child(play)))
            .child(slider_row("Volume", vol, format!("{:.0}%", c.volume * 100.0)))
    }

    /// KEYS: the keys pressed, drawn over the screen (docs/plans/keycaps.md).
    fn keys_part(&self, look: ScreenZoomPointer, set: impl Fn(ScreenZoomPointer) -> Command + Copy + 'static, cx: &mut Context<Self>) -> Div {
        use lightair_model::{KeyPosition as P, KeyStyle as S, KeyWhich as W, Keycaps};
        let k = look.keys;
        let with = move |keys: Keycaps| set(ScreenZoomPointer { keys, ..look });
        let on = super::settings::switch("screen-keys-on", k.on)
            .on_click(cx.listener(move |this, _, _, cx| this.exec(with(Keycaps { on: !k.on, ..k }), cx)));
        let mut part = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("KEYS", "Draws the keys you press over the screen, so viewers can follow your shortcuts. Keys typed into password fields are never shown or recorded."))
            .child(tip_row("Show keys", "Off by default. Keys are drawn over this scene's screen, live and in a recording that isn't a take; a take keeps its keys so you can change how they look in the Editor.", div().flex().child(on)));
        if !k.on {
            return part;
        }
        if !CAN_LISTEN.get() {
            part = part.child(note("Keys need Input Monitoring for Lightair (see Clicks above)."));
        }
        let opts = |v: Vec<(&'static str, Keycaps, bool)>| -> Vec<(&'static str, Command, bool)> {
            v.into_iter().map(|(n, kk, on)| (n, with(kk), on)).collect()
        };
        let which = self.segmented(
            "screen-keys-which",
            opts(vec![("Shortcuts", Keycaps { which: W::Shortcuts, ..k }, k.which == W::Shortcuts), ("All keys", Keycaps { which: W::All, ..k }, k.which == W::All)]),
            cx,
        );
        let style = self.segmented(
            "screen-keys-style",
            opts(vec![
                ("Dark", Keycaps { style: S::Dark, ..k }, k.style == S::Dark),
                ("Light", Keycaps { style: S::Light, ..k }, k.style == S::Light),
                ("Outline", Keycaps { style: S::Outline, ..k }, k.style == S::Outline),
                ("Plain", Keycaps { style: S::Plain, ..k }, k.style == S::Plain),
            ]),
            cx,
        );
        let spots = |names: [(&'static str, P); 3]| opts(names.into_iter().map(|(n, p)| (n, Keycaps { position: p, ..k }, k.position == p)).collect());
        let top = self.segmented("screen-keys-top", spots([("Top left", P::TopLeft), ("Top", P::TopCentre), ("Top right", P::TopRight)]), cx);
        let bottom = self.segmented("screen-keys-bottom", spots([("Bottom left", P::BottomLeft), ("Bottom", P::BottomCentre), ("Bottom right", P::BottomRight)]), cx);
        let size = self.slider("screen-keys-size".to_string(), (0.5, 2.0, 0.1), k.size, move |v| with(Keycaps { size: v, ..k }), cx);
        part.child(tip_row("Which", "Shortcuts: keys held with ⌘, ⌃ or ⌥, and Return, Esc, Tab, the arrows and function keys. All keys also shows typed letters, grouped into words. Keys typed into password fields are never shown, whichever you choose.", which))
            .child(row("Style", style))
            .child(tip_row("Position", "Where the keys sit over the picture. They stay put while the picture zooms.", div().flex().flex_col().gap_1().child(top).child(bottom)))
            .child(slider_row("Size", size, format!("{:.0}%", k.size * 100.0)))
            .child(note("Keys are recorded with the take, so you can change them later in the Editor."))
    }
}

fn rgb_colour(rgb: u32) -> Rgba {
    gpui_kit::rgb(rgb)
}
