//! The virtual camera's panel (the ⌄ beside its button in the title bar) and its window. The
//! camera and the window show the same picture, chosen here: a canvas (asked only with
//! several), then the scene on air or a scene of its own. The window is only that picture, at
//! the canvas's size in pixels, so a call app can share it like a screen.

use std::time::{Duration, Instant};

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use lightair_host::outputs::OutputState;
use lightair_host::vcam::Setup;
use lightair_model::{Id, Workspace};
use lightair_preview::Preview;

use super::StudioWindow;
use crate::studio::Studio;
use crate::ui::{self, tok};

/// The panel's width.
const CARD_W: f32 = 300.;
/// How often the panel's picture is drawn while it's open (a glance, not a monitor).
const CARD_FPS: u32 = 15;

/// What the camera and its window show: a canvas, and a scene laid out in it (`None`: the scene
/// on air).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Shown {
    canvas: Id,
    scene: Option<Id>,
}

impl Shown {
    pub(super) fn of(w: &Workspace) -> Self {
        let choice = w.outputs.virtual_camera;
        let canvas = choice.canvas.filter(|c| w.canvas(*c).is_some()).unwrap_or_else(|| w.primary_canvas().id);
        Self { canvas, scene: choice.scene.filter(|s| w.scene(*s).is_some()) }
    }
}

/// A picture of what's shown, drawn by Lightair's own compositor.
pub(super) struct Picture {
    preview: Preview,
    canvas: Id,
    source: Option<(Id, Id)>,
    /// When the scene's picture was last looked up (a rebuild replaces it).
    looked: Option<Instant>,
    scene: Option<Id>,
    /// A lookup is on its way (asked without waiting on the engine).
    asking: bool,
}

/// The answer to a scene's picture lookup: (the scene, its picture).
type Looked = futures_channel::oneshot::Receiver<(Id, Option<(Id, Id)>)>;

impl Picture {
    /// `slot` showing `shown`: a new preview for another canvas, another scene in place. The
    /// scene's picture is looked up again at most once a second, without waiting: the answer
    /// comes on the receiver returned, for [`Picture::looked`]. True when the preview is new.
    fn follow(
        slot: &mut Option<Picture>,
        studio: &Studio,
        shown: Shown,
        size: Option<(u32, u32)>,
        rate: Option<u32>,
    ) -> (bool, Option<Looked>) {
        if slot.as_ref().is_some_and(|p| p.canvas != shown.canvas) {
            *slot = None;
        }
        let mut made = false;
        if slot.is_none() {
            let canvas = shown.canvas;
            let Some(r) = studio.engine().call(move |s| s.reconciler.canvas_ref(canvas)) else { return (false, None) };
            let preview = Preview::attach_canvas(r);
            #[cfg(any(target_os = "macos", windows))]
            if lightair_host::bridge::own() && !preview.compose_program() {
                tracing::warn!("the compositor didn't start: the virtual camera's picture stays empty");
            }
            *slot = Some(Picture { preview, canvas, source: None, looked: None, scene: None, asking: false });
            made = true;
        }
        let Some(p) = slot.as_mut() else { return (false, None) };
        p.preview.set_size(size);
        p.preview.set_rate(rate);
        let stale = p.looked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) && !p.asking;
        if p.scene != shown.scene || stale {
            p.looked = Some(Instant::now());
            p.scene = shown.scene;
            let canvas = shown.canvas;
            let Some(scene) = shown.scene else {
                if p.source.is_some() {
                    p.preview.set_source(None);
                    p.source = None;
                }
                return (made, None);
            };
            p.asking = true;
            let (tx, rx) = futures_channel::oneshot::channel();
            studio.engine().post(move |s| {
                let _ = tx.send((scene, s.reconciler.scene_source_ref(scene, canvas)));
            });
            return (made, Some(rx));
        }
        (made, None)
    }

    /// A lookup's answer (`None`: none came): shown if its scene is still the one shown.
    fn looked(slot: &mut Option<Picture>, answer: Option<(Id, Option<(Id, Id)>)>) {
        let Some(p) = slot.as_mut() else { return };
        p.asking = false;
        let Some((scene, next)) = answer else { return };
        if p.scene == Some(scene) && next != p.source {
            p.preview.set_source(next);
            p.source = next;
        }
    }
}

/// The panel and the window, as the main window keeps them.
#[derive(Default)]
pub(super) struct VcamUi {
    open: bool,
    /// When a click outside last closed it (that click on ⌄ mustn't open it again).
    closed: Option<Instant>,
    /// The list of scenes open under Shows.
    shows_open: bool,
    /// Its picture: a view of its own, so a new frame redraws only it.
    picture: Option<Entity<CardPicture>>,
    window: Option<(AnyWindowHandle, Entity<VcamWindow>)>,
}

impl VcamUi {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
}

/// Lightair's camera's set-up: what sets it up (a device search on macOS), kept for the panel
/// and the console.
pub(super) static SETUP: crate::slow::Slow<Vec<Setup>> =
    crate::slow::Slow::new(Duration::from_secs(2), |_| lightair_host::vcam::setup());
/// Windows: Lightair's camera is registered (a registry read).
static INSTALLED: crate::slow::Slow<bool> =
    crate::slow::Slow::new(Duration::from_secs(2), |_| lightair_host::vcam::installed());

impl StudioWindow {
    /// Opens the panel, or closes it.
    pub(super) fn toggle_vcam_panel(&mut self, cx: &mut Context<Self>) {
        if self.vcam.closed.take().is_some_and(|t| t.elapsed().as_millis() < 300) {
            return;
        }
        if self.vcam.open {
            self.close_vcam_panel(cx);
            return;
        }
        self.vcam.open = true;
        self.vcam.shows_open = false;
        // what it offers to set up, looked at again as it opens (the last answer meanwhile)
        SETUP.forget();
        INSTALLED.forget();
        let studio = self.studio.clone();
        self.vcam.picture = Some(cx.new(|cx| CardPicture::new(studio, cx)));
        cx.notify();
    }

    /// Opens the list of scenes under Shows, or shuts it (the check driver's).
    pub(super) fn toggle_vcam_shows(&mut self, cx: &mut Context<Self>) {
        self.vcam.shows_open = !self.vcam.shows_open;
        cx.notify();
    }

    /// The window's handle, while it's open.
    pub(super) fn vcam_window_handle(&self) -> Option<AnyWindowHandle> {
        self.vcam.window.as_ref().map(|(h, _)| *h)
    }

    fn close_vcam_panel(&mut self, cx: &mut Context<Self>) {
        self.vcam.open = false;
        self.vcam.picture = None;
        cx.notify();
    }

    /// The panel's picture follows what the camera shows (at once, after a choice).
    fn vcam_follow(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.vcam.picture {
            p.update(cx, |p, cx| p.follow(cx));
        }
    }

    /// The panel, under the ⌄ (nothing while it's shut).
    pub(super) fn vcam_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.vcam.open {
            return None;
        }
        let studio = self.studio.read(cx);
        let workspace = studio.workspace();
        let shown = Shown::of(workspace);
        let canvas = workspace.canvas(shown.canvas)?.clone();
        let several = workspace.canvases.len() > 1;
        let on_air = shown.scene.is_none() || shown.scene == workspace.program;
        let state = studio.virtual_camera();
        let camera_on = matches!(state, OutputState::Active { .. } | OutputState::Starting);
        let failed = match &state {
            OutputState::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let listed = studio.virtual_camera_name;
        let window_on = self.vcam.window.is_some();
        let tip = format!(
            "In Zoom, Meet and other apps, choose the camera “{listed}”, or share the window “{}”.",
            window_title(&canvas.name)
        );

        // the canvases, side by side (only with several)
        let canvases = several.then(|| {
            let mut seg =
                div().flex().p(px(2.)).rounded(px(7.)).bg(tok::bg_panel()).border_1().border_color(tok::border());
            for c in &workspace.canvases {
                let (id, chosen) = (c.id, c.id == shown.canvas);
                let tall = c.height > c.width;
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("vcam-canvas-{id}")))
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if chosen { tok::text() } else { tok::text_secondary() })
                        .when(chosen, |d| d.bg(tok::bg_selected()))
                        .when(!chosen, |d| d.hover(|d| d.text_color(tok::text())))
                        .child(
                            div()
                                .flex_none()
                                .w(px(if tall { 7. } else { 12. }))
                                .h(px(if tall { 11. } else { 7. }))
                                .rounded(px(2.))
                                .border_1()
                                .border_color(if chosen { tok::text() } else { tok::text_secondary() }),
                        )
                        .child(div().min_w_0().truncate().child(c.name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.studio.update(cx, |s, cx| s.set_virtual_camera_canvas(Some(id), cx));
                            this.vcam_follow(cx);
                        })),
                );
            }
            seg
        });

        // the picture, at the canvas's shape inside a 16:9 well
        let pw = CARD_W - 24.;
        let ph = pw * 9. / 16.;
        let (cw, ch) = (canvas.width.max(1) as f32, canvas.height.max(1) as f32);
        let s = (pw / cw).min(ph / ch);
        let picture = div()
            .relative()
            .w(px(pw))
            .h(px(ph))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(tok::bg_canvas_well())
            .border_1()
            .border_color(tok::border())
            .child(div().w(px(cw * s)).h(px(ch * s)).children(self.vcam.picture.clone()))
            .when(on_air, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .left(px(6.))
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(3.))
                        .bg(tok::live())
                        .text_size(px(9.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui_kit::white())
                        .child("ON AIR"),
                )
            })
            .child(
                div()
                    .absolute()
                    .bottom(px(6.))
                    .right(px(6.))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(gpui_kit::black().opacity(0.6))
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui_kit::white())
                    .child(format!("{} × {}", canvas.width, canvas.height)),
            );

        // what it shows: the scene on air, or a scene of its own (the list opens in the panel)
        let shown_name =
            shown.scene.and_then(|s| workspace.scene(s)).map_or_else(|| "Scene on air".to_string(), |s| s.name.clone());
        let shows_open = self.vcam.shows_open;
        let now = Instant::now();
        let turned = ui::motion::remembered(&"vcam-shows-turn".into(), if shows_open { 1.0 } else { 0.0 }, now);
        if turned.moving(now) {
            self.motion_frame.set(true);
        }
        let turn = turned.value(now);
        let mut choices: Vec<(Option<Id>, String, bool)> = vec![(None, "Scene on air".into(), false)];
        choices.extend(workspace.scenes.iter().map(|s| (Some(s.id), s.name.clone(), Some(s.id) == workspace.program)));
        let shows = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().flex_none().text_size(px(13.)).text_color(tok::text_secondary()).child("Shows"))
            .child(
                div()
                    .id("vcam-shows")
                    .min_w_0()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pl(px(10.))
                    .pr(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(tok::border())
                    .bg(tok::bg_panel())
                    .cursor_pointer()
                    .hover(|d| d.border_color(tok::border_strong()))
                    .text_size(px(13.))
                    .child(div().min_w_0().truncate().child(shown_name))
                    // down, turning up while the list is open
                    .child(
                        ui::icon("chevron-down")
                            .size(px(14.))
                            .text_color(tok::text_secondary())
                            .rotate(radians(std::f32::consts::PI * turn)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.vcam.shows_open = !this.vcam.shows_open;
                        cx.notify();
                    })),
            );
        let list = ui::motion::reveal("vcam-shows-list", 12., shows_open, || {
            let mut list = div()
                .flex()
                .flex_col()
                .p_1()
                .rounded(px(8.))
                .bg(tok::bg_panel())
                .border_1()
                .border_color(tok::border());
            for (i, (scene, name, program)) in choices.into_iter().enumerate() {
                let chosen = scene == shown.scene;
                list = list
                    .child(
                        div()
                            .id(("vcam-scene", i))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|d| d.bg(tok::bg_selected()))
                            .text_size(px(13.))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .when(chosen, |d| d.child(ui::icon("check").size(px(14.)).text_color(tok::text()))),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            // the scene on air, marked
                            .when(program, |d| d.child(div().flex_none().size(px(6.)).rounded_full().bg(tok::live())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.vcam.shows_open = false;
                                this.studio.update(cx, |s, cx| s.set_virtual_camera_scene(scene, cx));
                                this.vcam_follow(cx);
                                cx.notify();
                            })),
                    )
                    .when(i == 0, |d| d.child(div().h(px(1.)).my_1().bg(tok::border())));
            }
            list
        });

        // the two ways out: the camera (or what it needs first) and the window
        // Allow or Install, when the camera needs it, without Remove (Settings › Camera has it)
        // (Windows: Install only while there's no camera at all; one already there still works)
        let installed = INSTALLED.get();
        let setup = SETUP.get().into_iter().find(|s| *s == Setup::Allow || (*s == Setup::Install && !installed));
        let camera_control = match setup {
            Some(setup) => {
                let (label, why) = match setup {
                    Setup::Allow => ("Allow…", "macOS asks you to allow Lightair’s camera once, in System Settings."),
                    _ => ("Install…", "Windows asks for an administrator’s approval once."),
                };
                div()
                    .id("vcam-setup")
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(tok::border_strong())
                    .bg(tok::bg_selected())
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label)
                    .tooltip(ui::tip(why))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.studio.update(cx, |s, cx| s.set_up_virtual_camera(setup, cx));
                        this.close_vcam_panel(cx);
                    }))
                    .into_any_element()
            }
            None => ui::switch_small("vcam-camera-switch", camera_on)
                .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.toggle_virtual_camera(cx))))
                .into_any_element(),
        };
        let row = |id: &'static str, icon: &str, label: &'static str, control: AnyElement| {
            div()
                .id(id)
                .h(px(36.))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(6.))
                .rounded(px(6.))
                .child(ui::icon(icon).size(px(16.)).text_color(tok::text_secondary()))
                .child(div().flex_1().text_size(px(13.)).child(label))
                .child(control)
        };
        let camera_row = row("vcam-camera", "lightair-virtual-camera", "Camera", camera_control)
            .when_some(failed, |d, e| d.child(ui::info("vcam-camera-failed", e).text_color(tok::warn())));
        let window_row = row(
            "vcam-window",
            "app-window",
            "Window",
            ui::switch_small("vcam-window-switch", window_on)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_vcam_window(window, cx)))
                .into_any_element(),
        );

        let card = div()
            .id("vcam-panel")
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
                this.vcam.closed = Some(Instant::now());
                this.close_vcam_panel(cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Virtual camera"))
                    .child(ui::info("vcam-about", tip)),
            )
            .children(canvases)
            .child(picture)
            .child(shows)
            .child(list)
            .child(div().h(px(1.)).mx(px(-12.)).bg(tok::border()))
            .child(div().flex().flex_col().gap(px(2.)).mx(px(-6.)).my(px(-4.)).child(camera_row).child(window_row));
        // under the ⌄: the button's right edge on macOS (the right of the title bar), its left on
        // Windows
        let anchor = if cfg!(windows) { Anchor::TopLeft } else { Anchor::TopRight };
        Some(
            div()
                .absolute()
                .top(px(36.))
                .when(cfg!(windows), |d| d.left_0())
                .when(!cfg!(windows), |d| d.right_0())
                .size_0()
                .child(
                    deferred(anchored().anchor(anchor).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1),
                )
                .into_any_element(),
        )
    }

    /// Opens the window showing what the camera shows, or closes it.
    pub(super) fn toggle_vcam_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((handle, _)) = self.vcam.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            });
            cx.notify();
            return;
        }
        let studio = self.studio.clone();
        let workspace = studio.read(cx).workspace().clone();
        let shown = Shown::of(&workspace);
        let Some(canvas) = workspace.canvas(shown.canvas).cloned() else { return };
        let me = cx.entity().downgrade();
        let main = window.window_handle();
        // the canvas's size in pixels (in points, on this display), smaller only if the screen is
        let scale = window.scale_factor().max(1.0);
        let natural = size(px(canvas.width as f32 / scale), px(canvas.height as f32 / scale));
        let room = window.display(cx).map(|d| d.bounds().size).unwrap_or(natural);
        let fit = (f32::from(room.width) * 0.9 / f32::from(natural.width))
            .min(f32::from(room.height) * 0.9 / f32::from(natural.height))
            .min(1.0);
        let at = size(natural.width * fit, natural.height * fit);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(at, cx)),
            // the picture only: no title bar drawn, its buttons away until the pointer's over
            // its top edge; the title names it in share pickers
            titlebar: Some(TitlebarOptions {
                title: Some(window_title(&canvas.name).into()),
                appears_transparent: true,
                traffic_light_position: Some(HIDDEN_BUTTONS),
            }),
            window_background: if crate::native_preview::on() {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            window_min_size: Some(size(px(160.), px(90.))),
            focus: true,
            ..Default::default()
        };
        cx.defer(move |cx| {
            let me2 = me.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                let closing = me2.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    if let Some(me) = closing.upgrade() {
                        me.update(cx, |this, cx| {
                            this.vcam.window = None;
                            cx.notify();
                        });
                    }
                    true
                });
                cx.new(|cx| VcamWindow::new(me2, studio, window, cx))
            });
            let _ = main.update(cx, |_, _, cx| {
                let Some(me) = me.upgrade() else { return };
                me.update(cx, |this, cx| {
                    match opened {
                        Ok((handle, view)) => this.vcam.window = Some((handle, view)),
                        Err(e) => tracing::warn!(%e, "virtual camera window"),
                    }
                    cx.notify();
                })
            });
        });
    }
}

/// The panel's picture: what the camera shows, a few times a second while the panel's open.
/// Its own view, so a new frame redraws it and not the window's panels.
pub(super) struct CardPicture {
    studio: Entity<Studio>,
    picture: Option<Picture>,
    frames: u64,
}

impl CardPicture {
    fn new(studio: Entity<Studio>, cx: &mut Context<Self>) -> Self {
        let mut this = Self { studio, picture: None, frames: 0 };
        this.follow(cx);
        // the picture moves: drawn as frames come, until the panel shuts (and drops this)
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1000 / CARD_FPS as u64)).await;
                let go = this.update(cx, |this, cx| {
                    this.follow(cx);
                    let frames = this.picture.as_ref().map_or(0, |p| p.preview.frames());
                    if frames != this.frames {
                        this.frames = frames;
                        cx.notify();
                    }
                });
                if go.is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let shown = Shown::of(studio.workspace());
        let Some(canvas) = studio.workspace().canvas(shown.canvas) else { return };
        // drawn at twice its size in the panel (sharp on Retina), fitted in the 16:9 well
        let (ww, wh) = ((CARD_W - 24.) as u32 * 2, (CARD_W - 24.) as u32 * 2 * 9 / 16);
        let (cw, ch) = (canvas.width.max(1), canvas.height.max(1));
        let fit = if cw * wh > ch * ww { (ww, (ww * ch / cw).max(2)) } else { ((wh * cw / ch).max(2), wh) };
        let (_, asked) = Picture::follow(&mut self.picture, studio, shown, Some(fit), Some(CARD_FPS));
        if let Some(rx) = asked {
            cx.spawn(async move |this, cx| {
                let answer = rx.await.ok();
                let _ = this.update(cx, |this, _| Picture::looked(&mut this.picture, answer));
            })
            .detach();
        }
    }
}

impl Render for CardPicture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let frame = self.picture.as_ref().and_then(|p| p.preview.latest_frame());
        div().size_full().children(frame.map(|f| crate::frame_view::frame(f).size_full().object_fit(ObjectFit::Fill)))
    }
}

/// The window's title, as share pickers list it.
fn window_title(canvas: &str) -> String {
    format!("Lightair: {canvas}")
}

/// Where the window's buttons go while they're away: out of the window, where nothing draws them.
const HIDDEN_BUTTONS: Point<Pixels> = point(px(-80.), px(-80.));
/// Where they show while the pointer is over the window's top edge.
#[cfg(target_os = "macos")]
const SHOWN_BUTTONS: Point<Pixels> = point(px(12.), px(14.));

/// The window: only the picture, fitted, on black. Drag it anywhere to move it; right-click for
/// its size, full screen and Close.
pub(super) struct VcamWindow {
    studio: Entity<Studio>,
    me: WeakEntity<StudioWindow>,
    /// Its layer, under its UI, that the picture shows in (made on first draw).
    native: crate::native_preview::Shared,
    picture: Option<Picture>,
    /// The picture's key in its layer.
    key: Id,
    shown: Shown,
    buttons: bool,
    focus: FocusHandle,
    frames: u64,
    /// The title set on the window (set again only when it changes).
    title: Option<String>,
    _observe: Subscription,
}

impl VcamWindow {
    fn new(me: WeakEntity<StudioWindow>, studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&studio, |this, _, cx| {
            if this.follow(cx) {
                cx.notify();
            }
        });
        let shown = Shown::of(studio.read(cx).workspace());
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            studio,
            me,
            native: Default::default(),
            picture: None,
            key: Id::new(),
            shown,
            buttons: false,
            focus,
            frames: 0,
            title: None,
            _observe: observe,
        };
        this.follow(cx);
        // drawn by GPUI where there's no layer to draw it under the UI: redrawn as frames come
        if !crate::native_preview::on() {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    let go = this.update(cx, |this, cx| {
                        let frames = this.picture.as_ref().map_or(0, |p| p.preview.frames());
                        if frames != this.frames {
                            this.frames = frames;
                            cx.notify();
                        }
                    });
                    if go.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        this
    }

    /// Follows what the camera shows; true when what the window shows changed.
    fn follow(&mut self, cx: &mut Context<Self>) -> bool {
        let studio = self.studio.read(cx);
        let shown = Shown::of(studio.workspace());
        let changed = shown != self.shown;
        self.shown = shown;
        let (made, asked) = Picture::follow(&mut self.picture, studio, shown, None, None);
        if made {
            self.layer();
        }
        if let Some(rx) = asked {
            cx.spawn(async move |this, cx| {
                let answer = rx.await.ok();
                let _ = this.update(cx, |this, _| Picture::looked(&mut this.picture, answer));
            })
            .detach();
        }
        changed || made
    }

    /// The picture shows in the window's layer (macOS: presented in a Metal layer, so it's shown
    /// sooner, and straight to the display full screen: the window used as a monitor).
    fn layer(&mut self) {
        let mut native = self.native.borrow_mut();
        if let (Some(n), Some(p)) = (native.as_mut(), self.picture.as_ref()) {
            #[cfg(target_os = "macos")]
            p.preview.set_layer(Some(n.direct_picture(self.key)));
            #[cfg(not(target_os = "macos"))]
            p.preview.set_layer(Some(n.picture(self.key)));
        }
    }

    /// Back to the canvas's size in pixels.
    fn actual_size(&self, window: &mut Window, cx: &App) {
        let Some(canvas) = self.studio.read(cx).workspace().canvas(self.shown.canvas) else { return };
        let scale = window.scale_factor().max(1.0);
        window.resize(size(px(canvas.width as f32 / scale), px(canvas.height as f32 / scale)));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(me) = self.me.upgrade() {
            me.update(cx, |this, cx| {
                this.vcam.window = None;
                cx.notify();
            });
        }
        window.remove_window();
    }
}

impl VcamWindow {
    /// Windows: the window's title bar, while the pointer's over its top edge: the canvas's name
    /// on a part that moves the window (a double click maximises it), then full screen,
    /// minimise, maximise and close. Windows handles all but full screen itself, as a native
    /// window's.
    fn control_bar(&self, window: &Window) -> impl IntoElement {
        let full = window.is_fullscreen();
        let maximized = window.is_maximized();
        let glyph = |id: &'static str, glyph: char| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .font_family(super::caption_font())
                .text_size(px(10.))
                .text_color(rgb(0xFFFFFF))
                .child(glyph.to_string())
        };
        let button = |id: &'static str, g: char, area: WindowControlArea, close: bool| {
            glyph(id, g)
                .when(close, |d| d.hover(|s| s.bg(rgb(0xC42B1C))).active(|s| s.bg(rgb(0xB22A1C))))
                .when(!close, |d| d.hover(|s| s.bg(hsla(0., 0., 1., 0.15))).active(|s| s.bg(hsla(0., 0., 1., 0.25))))
                .window_control_area(area)
        };
        // full screen and back (Segoe's glyphs for them). Nothing on the bar occludes or covers
        // the strip under it (no tooltip either): the strip's hover is what keeps the bar up.
        let fullscreen = glyph("vcam-fullscreen", if full { '\u{E73F}' } else { '\u{E740}' })
            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
            .active(|s| s.bg(hsla(0., 0., 1., 0.25)))
            // on the press, kept from the window's own (a second press there is full screen too)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                cx.stop_propagation();
                window.toggle_fullscreen();
            });
        div()
            .flex()
            .items_center()
            .size_full()
            .bg(hsla(0., 0., 0., 0.6))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl_3()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .text_color(rgb(0xFFFFFF))
                    .window_control_area(WindowControlArea::Drag)
                    .child(self.title.clone().unwrap_or_default()),
            )
            .child(fullscreen)
            .when(!full, |d| {
                d.child(button("vcam-minimize", '\u{E921}', WindowControlArea::Min, false)).child(button(
                    "vcam-maximize",
                    if maximized { '\u{E923}' } else { '\u{E922}' },
                    WindowControlArea::Max,
                    false,
                ))
            })
            .child(button("vcam-close", '\u{E8BB}', WindowControlArea::Close, true))
    }
}

impl Drop for VcamWindow {
    fn drop(&mut self) {
        if let Some(p) = &self.picture {
            p.preview.set_layer(None);
        }
    }
}

impl Render for VcamWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let first = self.native.borrow().is_none();
        if first && crate::native_preview::on() {
            let black: Hsla = gpui_kit::black();
            *self.native.borrow_mut() = crate::native_preview::NativePreview::attach(window, black, black);
            self.layer();
        }
        let under = self.native.borrow().is_some();
        let workspace = self.studio.read(cx).workspace();
        let (cw, ch) =
            workspace.canvas(self.shown.canvas).map_or((16., 9.), |c| (c.width.max(1) as f32, c.height.max(1) as f32));
        let title = workspace.canvas(self.shown.canvas).map(|c| window_title(&c.name));
        if let Some(t) = title
            && self.title.as_ref() != Some(&t)
        {
            window.set_window_title(&t);
            self.title = Some(t);
        }
        let layer = self.native.clone();
        let key = self.key;
        let frame = (!under).then(|| self.picture.as_ref().and_then(|p| p.preview.latest_frame())).flatten();
        let me = cx.entity().downgrade();
        div()
            .id("vcam-window")
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .when(!under, |d| d.bg(gpui_kit::black()))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                let cmd = if cfg!(target_os = "macos") { k.modifiers.platform } else { k.modifiers.control };
                if cmd && k.key == "w" {
                    this.close(window, cx);
                } else if cmd && k.key == "0" {
                    this.actual_size(window, cx);
                } else if (k.key == "f" && k.modifiers.control && k.modifiers.platform)
                    || (cfg!(windows) && k.key == "f11")
                    || (k.key == "escape" && window.is_fullscreen())
                {
                    window.toggle_fullscreen();
                }
            }))
            // dragged anywhere, it moves
            .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _| {
                if ev.click_count == 1 {
                    window.start_window_move();
                } else if cfg!(windows) && ev.click_count == 2 {
                    // (Windows: the bar at the top moves it)
                    window.toggle_fullscreen();
                }
            })
            .context_menu(move |menu, _, _| {
                let act = |f: fn(&mut VcamWindow, &mut Window, &mut Context<VcamWindow>)| {
                    let me = me.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| f(this, window, cx));
                        }
                    }
                };
                menu.item(
                    PopupMenuItem::new("Actual size").on_click(act(|this, window, cx| this.actual_size(window, cx))),
                )
                .item(PopupMenuItem::new("Full screen").on_click(act(|_, window, _| window.toggle_fullscreen())))
                .separator()
                .item(PopupMenuItem::new("Close").on_click(act(|this, window, cx| this.close(window, cx))))
            })
            // the picture, fitted (under the UI, in its layer)
            .child(
                canvas(
                    move |b, _, _| {
                        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
                        let s = (bw / cw).min(bh / ch);
                        let (w, h) = (cw * s, ch * s);
                        let at = point(b.origin.x + px((bw - w) / 2.0), b.origin.y + px((bh - h) / 2.0));
                        if let Some(n) = layer.borrow_mut().as_mut() {
                            n.place(Some(b), &[(key, Bounds::new(at, size(px(w), px(h))))]);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(frame.map(|f| crate::frame_view::frame(f).absolute().size_full().object_fit(ObjectFit::Contain)))
            // the window's buttons, only while the pointer's over its top edge (macOS's own; on
            // Windows a bar of Lightair's: the window has no title bar there)
            .child(
                div()
                    .id("vcam-window-top")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(36.))
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        if this.buttons != *hovered {
                            this.buttons = *hovered;
                            #[cfg(target_os = "macos")]
                            window.set_traffic_light_position(if *hovered { SHOWN_BUTTONS } else { HIDDEN_BUTTONS });
                            #[cfg(not(target_os = "macos"))]
                            let _ = window;
                            cx.notify();
                        }
                    }))
                    .when(cfg!(windows) && self.buttons, |d| d.child(self.control_bar(window))),
            )
    }
}
