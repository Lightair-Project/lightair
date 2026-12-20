//! Studio mode level with the pros (docs/plans/studio-mode-pro.md): the Program column with its
//! T-bar, Swap, the four quick transitions, the transition Take and the T-bar play, Preview, and
//! Take. The T-bar mixes the cued scene over what's on air by hand (`lightair_host::show::mix`,
//! drawn by the compositor); Take and the quick buttons play their transition on the engine, and
//! the handle follows them.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use lightair_host::show::{self, Mix};
use lightair_model::{Command, Id, TransitionKind, TransitionSettings, Workspace};

use super::StudioWindow;
use crate::ui::motion::{self, BASE};
use crate::ui::{self, tok};

/// The Program column's width (the T-bar strip is part of it).
const COLUMN_W: f32 = 320.;
const STRIP_W: f32 = 30.;
const HANDLE_H: f32 = 16.;
/// Where the T-bar counts as at the bottom: let go there and the scene is taken.
const AT_BOTTOM: f32 = 0.97;

/// What the Program column keeps between draws.
#[derive(Default)]
pub(super) struct StudioUi {
    /// The T-bar's handle held by the pointer, as a progress.
    drag: Cell<Option<f32>>,
    /// Let go early: when, and from where (it eases back to the top).
    spring: Cell<Option<(Instant, f32)>>,
    /// A take or quick transition under way: when it began and how long it lasts (ms).
    taking: Cell<Option<(Instant, u32)>>,
    /// The scenes a take under way goes between: what was on air, and what it takes to air.
    taking_between: Cell<Option<(Id, Id)>>,
    /// The track's bounds, as last drawn.
    track: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// A transition preview plays on the stage until then.
    previewing: Cell<Option<Instant>>,
    /// The quick transition whose popover is open.
    slot: Option<usize>,
    /// When a click outside last closed the popover.
    slot_closed: Option<Instant>,
}

/// The transition a take of `to` uses with `from` on air: the rule for that pair, the scene's
/// own, else the workspace's (as the engine picks it).
pub(super) fn transition_for(w: &Workspace, from: Option<Id>, to: Id) -> TransitionSettings {
    let scene = w.scene(to);
    from.and_then(|f| scene.and_then(|s| s.transitions_from.get(&f).copied()))
        .or_else(|| scene.and_then(|s| s.transition))
        .unwrap_or(w.transition)
}

fn seconds(ms: u32) -> String {
    format!("{:.1} s", ms as f32 / 1000.0)
}

impl StudioWindow {
    /// The scene waiting to go on air: the one selected in Studio mode, when it isn't on air.
    pub(super) fn cued_scene(&self, cx: &App) -> Option<Id> {
        let studio = self.studio.read(cx);
        studio.selected_scene.filter(|s| self.cue_scenes && Some(*s) != studio.workspace().program)
    }

    /// Studio mode's Take: the cued scene goes on air with the Take transition.
    pub(super) fn take(&mut self, cx: &mut Context<Self>) {
        self.take_with(None, cx);
    }

    /// A take with quick transition `quick` (0 to 3), or with the Take transition.
    pub(super) fn take_with(&mut self, quick: Option<usize>, cx: &mut Context<Self>) {
        let Some(scene) = self.cued_scene(cx) else { return };
        self.put_on_air(scene, quick, cx);
    }

    /// `scene` on air with a quick transition or the usual one, the T-bar's handle following it.
    fn put_on_air(&mut self, scene: Id, quick: Option<usize>, cx: &mut Context<Self>) {
        let w = self.studio.read(cx).workspace().clone();
        let t = match quick.and_then(|i| w.quick_transitions.get(i)) {
            Some(t) => {
                // used once, for this change of program (the engine's `next_transition`)
                let settings = *t;
                self.studio.read(cx).engine().call(move |s| s.reconciler.next_transition = Some(settings));
                *t
            }
            None => transition_for(&w, w.program, scene),
        };
        self.end_mix();
        self.studio_ui.spring.set(None);
        self.studio_ui.drag.set(None);
        let playing = w.program.is_some() && w.program != Some(scene) && t.kind != TransitionKind::Cut;
        self.studio_ui.taking.set(playing.then(|| (Instant::now(), t.duration_ms)));
        self.studio_ui.taking_between.set(w.program.filter(|_| playing).map(|from| (from, scene)));
        self.exec(Command::SetProgram { scene: Some(scene) }, cx);
        self.motion_frame.set(true);
        cx.notify();
    }

    /// Swap: the cued scene goes on air and what was on air becomes the cued scene.
    pub(super) fn swap(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.cued_scene(cx) else { return };
        let old = self.studio.read(cx).workspace().program;
        self.put_on_air(scene, None, cx);
        if let Some(old) = old {
            self.studio.update(cx, |s, _| s.select_scene(old));
            self.sync_studio_preview(cx);
        }
    }

    /// Plays the Take transition on the stage between the cued scene and what's on air, without
    /// going on air.
    pub(super) fn preview_transition(&mut self, cx: &mut Context<Self>) {
        let Some(to) = self.cued_scene(cx) else { return };
        let w = self.studio.read(cx).workspace().clone();
        let Some(from) = w.program else { return };
        let t = transition_for(&w, w.program, to);
        let now = Instant::now();
        show::set_mix(Some(Mix { from, to, settings: t, started: now, hold: None, preview: true }));
        self.studio_ui.previewing.set(Some(now + Duration::from_millis(t.duration_ms.max(1) as u64) + Duration::from_millis(120)));
        self.motion_frame.set(true);
        cx.notify();
    }

    /// How many times the Program column's picture has changed: the compositor hands it a frame
    /// every tick, still or not, so a frame only counts when its pixels differ from the last
    /// one's (a still scene lets the window rest).
    pub(super) fn monitor_changes(&self) -> u64 {
        let Some(monitor) = &self.program_monitor else { return 0 };
        let (seen, signature, changes) = self.monitor_seen.get();
        let frames = monitor.frames();
        if frames == seen {
            return changes;
        }
        let now = monitor.latest_frame().and_then(|f| lightair_preview::frame_rgba(&f, 512)).map(|(_, _, px)| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            px.hash(&mut h);
            h.finish()
        });
        // (a picture that can't be read counts as changed)
        let changes = if now.is_some_and(|n| n == signature) { changes } else { changes + 1 };
        self.monitor_seen.set((frames, now.unwrap_or(0), changes));
        changes
    }

    /// Ends the mix the compositor draws (a preview, or the T-bar's).
    fn end_mix(&self) {
        show::set_mix(None);
        self.studio_ui.previewing.set(None);
    }

    /// Where the T-bar's handle is now, 0 to 1.
    pub(super) fn tbar_position(&self) -> f32 {
        self.tbar_progress()
    }

    /// The T-bar's handle, 0 to 1: where the hand holds it, where it eases back from, or how far
    /// the take under way has come. Retires what has finished.
    fn tbar_progress(&self) -> f32 {
        let ui = &self.studio_ui;
        let now = Instant::now();
        if let Some(p) = ui.drag.get() {
            return p;
        }
        if let Some((since, from)) = ui.spring.get() {
            let t = (now.saturating_duration_since(since).as_secs_f32() / BASE.as_secs_f32()).clamp(0.0, 1.0);
            if t >= 1.0 {
                ui.spring.set(None);
                self.end_mix();
                return 0.0;
            }
            self.motion_frame.set(true);
            let eased = 1.0 - (1.0 - t).powi(3);
            let p = from * (1.0 - eased);
            if let Some(m) = show::mix().filter(|m| !m.preview) {
                show::set_mix(Some(Mix { hold: Some(p), ..m }));
            }
            return p;
        }
        if let Some((since, ms)) = ui.taking.get() {
            let elapsed = now.saturating_duration_since(since).as_millis() as u32;
            if elapsed >= ms {
                ui.taking.set(None);
                return 0.0;
            }
            self.motion_frame.set(true);
            return elapsed as f32 / ms.max(1) as f32;
        }
        if let Some(until) = ui.previewing.get() {
            if now >= until {
                self.end_mix();
            } else {
                self.motion_frame.set(true);
            }
        }
        0.0
    }

    /// The handle is where the pointer is along the track (`y` in the window).
    fn tbar_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(b) = self.studio_ui.track.get() else { return };
        let travel = (f32::from(b.size.height) - HANDLE_H).max(1.0);
        let p = ((f32::from(y) - f32::from(b.origin.y) - HANDLE_H / 2.0) / travel).clamp(0.0, 1.0);
        self.tbar_hold(p, cx);
    }

    /// The handle held at `p` (0 to 1): the cued scene mixed over what's on air that far.
    pub(super) fn tbar_hold(&mut self, p: f32, cx: &mut Context<Self>) {
        let Some(to) = self.cued_scene(cx) else { return };
        let w = self.studio.read(cx).workspace().clone();
        let Some(from) = w.program else { return };
        self.studio_ui.drag.set(Some(p));
        self.studio_ui.spring.set(None);
        let settings = w.transition;
        show::set_mix(Some(Mix { from, to, settings, started: Instant::now(), hold: Some(p), preview: false }));
        cx.notify();
    }

    fn tbar_down(&mut self, y: Pixels, cx: &mut Context<Self>) {
        if self.studio_ui.taking.get().is_some() {
            self.tbar_take_over(cx);
        }
        if self.cued_scene(cx).is_none() {
            return;
        }
        self.tbar_to(y, cx);
    }

    /// The hand takes over a take under way (as on a hardware switcher): what was on air is put
    /// back under the mix with a cut, the scene it was taking is cued again, and the handle is
    /// where the take had got to, to be moved from there.
    fn tbar_take_over(&mut self, cx: &mut Context<Self>) {
        let ui = &self.studio_ui;
        let (Some((since, ms)), Some((from, to))) = (ui.taking.take(), ui.taking_between.take()) else { return };
        let p = (Instant::now().saturating_duration_since(since).as_millis() as f32 / ms.max(1) as f32).clamp(0.0, AT_BOTTOM - 0.01);
        let cut = TransitionSettings { kind: TransitionKind::Cut, ..self.studio.read(cx).workspace().transition };
        self.studio.read(cx).engine().call(move |s| s.reconciler.next_transition = Some(cut));
        self.exec(Command::SetProgram { scene: Some(from) }, cx);
        self.studio.update(cx, |s, _| s.select_scene(to));
        self.sync_studio_preview(cx);
        self.tbar_hold(p, cx);
    }

    /// Let go: at the bottom the scene is taken; before it the handle goes back.
    pub(super) fn tbar_up(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.studio_ui.drag.take() else { return };
        if p >= AT_BOTTOM
            && let Some(scene) = self.cued_scene(cx)
        {
            // the picture is the new scene already: a cut changes nothing on screen, and the mix
            // is let go of once it's on air
            if let Some(m) = show::mix().filter(|m| !m.preview) {
                show::set_mix(Some(Mix { hold: Some(1.0), ..m }));
            }
            let cut = TransitionSettings { kind: TransitionKind::Cut, ..self.studio.read(cx).workspace().transition };
            self.studio.read(cx).engine().call(move |s| s.reconciler.next_transition = Some(cut));
            self.studio_ui.taking.set(None);
            self.studio_ui.taking_between.set(None);
            self.exec(Command::SetProgram { scene: Some(scene) }, cx);
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                show::set_mix(None);
            })
            .detach();
        } else {
            self.studio_ui.spring.set(Some((Instant::now(), p)));
            self.motion_frame.set(true);
        }
        cx.notify();
    }

    fn toggle_slot(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.studio_ui.slot_closed.take().is_some_and(|t| t.elapsed().as_millis() < 300) {
            return;
        }
        self.studio_ui.slot = if self.studio_ui.slot == Some(i) { None } else { Some(i) };
        cx.notify();
    }

    /// A labelled duration field (seconds shown, 0.1 to 5), dragged sideways or typed.
    fn duration_field(
        &self,
        key: &'static str,
        ms: u32,
        apply: impl Fn(u32) -> Command + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let apply: crate::number_field::Apply<Self> = Rc::new(move |this: &mut Self, v, cx| {
            let ms = (v.clamp(0.1, 5.0) * 1000.0).round() as u32;
            this.exec(apply(ms), cx);
        });
        let secs = ms as f32 / 1000.0;
        let field = crate::number_field::Field {
            key: key.into(),
            label: div().into_any_element(),
            value: secs,
            text: seconds(ms),
            step: 0.01,
            snap: 0.1,
            reset: None,
            apply,
        };
        crate::number_field::field(&self.number_fields, field, cx)
    }

    /// A transition's kind as a dropdown.
    fn kind_menu(
        &self,
        id: &'static str,
        current: TransitionKind,
        pick: impl Fn(TransitionKind) -> Command + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let pick = Rc::new(pick);
        Button::new(id).label(current.label()).small().outline().dropdown_caret(true).w_full().dropdown_menu(
            move |mut menu, _, _| {
                for kind in TransitionKind::ALL.into_iter().chain(TransitionKind::looks()) {
                    let (me, pick) = (me.clone(), pick.clone());
                    menu = menu.item(PopupMenuItem::new(kind.label()).checked(kind == current).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.exec(pick(kind), cx));
                        }
                    }));
                }
                menu
            },
        )
    }

    /// Studio mode's Program column: the T-bar strip, what's on air, what's cued with Swap, the
    /// transitions, Preview and Take.
    pub(super) fn program_column(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.program_monitor.as_ref().and_then(|p| p.latest_frame());
        let program_name = workspace.program.and_then(|id| workspace.scene(id)).map(|s| s.name.clone());
        let cued = self.cued_scene(cx);
        let cued_name = cued.and_then(|id| workspace.scene(id)).map(|s| s.name.clone());
        let f = workspace.primary_canvas();
        let progress = self.tbar_progress();
        let taking = self.studio_ui.taking.get();
        let can_take = cued.is_some() && taking.is_none();
        let current = workspace.transition;

        let label = |text: &str, name: Option<String>, color: Hsla| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .text_size(px(11.))
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(color).child(text.to_string()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_color(tok::text_secondary())
                        .child(name.unwrap_or_else(|| "—".into())),
                )
        };
        let keys = |s: &str| crate::ui::keys_label(s).into_owned();

        // ---- the quick transitions: four buttons, each a kind and a duration
        let mut quick = div().flex().gap_1p5();
        for (i, t) in workspace.quick_transitions.iter().enumerate() {
            let open = self.studio_ui.slot == Some(i);
            quick = quick.child(
                div()
                    .id(("quick", i))
                    .flex_1()
                    .min_w_0()
                    .h(px(38.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if open { tok::accent_primary() } else { tok::border() })
                    .bg(tok::bg_app())
                    .cursor_pointer()
                    .when(cued.is_some(), |d| d.hover(|d| d.bg(tok::bg_selected())))
                    .when(cued.is_none(), |d| d.opacity(0.45))
                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(t.kind.label()))
                    .child(div().text_size(px(10.)).font_family(ui::MONO).text_color(tok::text_tertiary()).child(
                        if t.kind == TransitionKind::Cut { "—".to_string() } else { seconds(t.duration_ms) },
                    ))
                    .tooltip(ui::tip(keys(&format!("{} on air at once (⌥{}). Right-click to change it.", t.kind.label(), i + 1))))
                    .on_click(cx.listener(move |this, _, _, cx| this.take_with(Some(i), cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_slot(i, cx);
                        }),
                    ),
            );
        }

        // ---- Take's transition: its kind and duration (and a direction for Slide and Wipe)
        let take_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.kind_menu(
                "take-kind",
                current.kind,
                move |kind| Command::SetTransition { settings: TransitionSettings { kind, ..current } },
                cx,
            )))
            .when(current.kind != TransitionKind::Cut, |d| {
                d.child(div().w(px(76.)).child(self.duration_field(
                    "take-duration",
                    current.duration_ms,
                    move |duration_ms| Command::SetTransition { settings: TransitionSettings { duration_ms, ..current } },
                    cx,
                )))
            });
        let direction_row = current.kind.directional().then(|| {
            use lightair_model::Direction as D;
            let dirs: Vec<(&'static str, Command, bool)> = [(D::Left, "←"), (D::Right, "→"), (D::Up, "↑"), (D::Down, "↓")]
                .into_iter()
                .map(|(d, l)| (l, Command::SetTransition { settings: TransitionSettings { direction: d, ..current } }, current.direction == d))
                .collect();
            self.segmented("take-direction", dirs, cx)
        });

        // ---- the bottom: Preview and Take
        let take_label = match taking {
            Some((since, ms)) => format!("Taking {} / {} ms", since.elapsed().as_millis().min(ms as u128), ms),
            None => "Take".to_string(),
        };
        let bottom = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                ui::icon_button("preview-transition", "play", if cued.is_some() { tok::text() } else { tok::text_tertiary() })
                    .size(px(32.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(tok::border())
                    .tooltip(ui::tip(keys("Preview the transition on the stage, without going on air (⌥⌘↩)")))
                    .when(cued.is_some(), |d| d.on_click(cx.listener(|this, _, _, cx| this.preview_transition(cx)))),
            )
            .child(
                div().flex_1().child(
                    Button::new("take")
                        .label(take_label)
                        .primary()
                        .w_full()
                        .disabled(!can_take)
                        .tooltip(keys("Put the cued scene on air (⌘↩)"))
                        .on_click(cx.listener(|this, _, _, cx| this.take(cx))),
                ),
            );

        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_3()
            .p_3()
            .child(label("ON AIR", program_name, tok::live()))
            .child(
                // the picture is as big as the room lets it be, at the canvas's shape, centred
                div()
                    .w_full()
                    .h(px(((COLUMN_W - STRIP_W - 24.) * f.height as f32 / f.width.max(1) as f32).min(240.)))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("program-monitor")
                            .relative()
                            .h_full()
                            .aspect_ratio(f.width as f32 / f.height.max(1) as f32)
                            .rounded(px(4.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(tok::live())
                            .bg(tok::bg_canvas_well())
                            .when_some(frame, |d, frame| {
                                d.child(crate::frame_view::frame(frame).absolute().size_full().object_fit(ObjectFit::Contain))
                            })
                            .context_menu({
                                let shell = cx.entity().downgrade();
                                move |m, _, _| m.item(super::menus::scopes_item(shell.clone(), super::scopes_panel::Source::Program))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(label("CUED", cued_name, tok::ok())))
                    .child(
                        Button::new("swap")
                            .label("Swap")
                            .xsmall()
                            .ghost()
                            .disabled(cued.is_none())
                            .tooltip(keys("The cued scene goes on air and the scene on air is cued (⌘⇧↩)"))
                            .on_click(cx.listener(|this, _, _, cx| this.swap(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_secondary()).child("TRANSITIONS"))
                            .child(ui::info(
                                "transitions-about",
                                keys("The four buttons play at once, whatever Take is set to (keys ⌥1 to ⌥4; right-click one to change it). Take and the T-bar play the transition under them. A scene can have its own in the Inspector."),
                            )),
                    )
                    .child(quick)
                    .child(take_row)
                    .children(direction_row),
            )
            .child(bottom);

        let strip = self.tbar_strip(progress, cued.is_some(), taking.is_some(), cx);
        div()
            .relative()
            .flex()
            .w(px(COLUMN_W))
            .border_l_1()
            .border_color(tok::border())
            .bg(tok::bg_panel())
            .child(strip)
            .child(body)
            .children(self.quick_popover(workspace, cx))
    }

    /// The T-bar: a vertical track with a white handle, the track filling as it goes down.
    fn tbar_strip(&self, progress: f32, enabled: bool, taking: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let held = self.studio_ui.drag.get().is_some();
        let now = Instant::now();
        let live = motion::remembered(&"tbar-live".into(), if held || taking || progress > 0.0 { 1.0 } else { 0.0 }, now);
        if live.moving(now) {
            self.motion_frame.set(true);
        }
        let fill = motion::mix_color(tok::border_strong(), tok::live(), live.value(now));
        let track = self.studio_ui.track.clone();
        let height = self.studio_ui.track.get().map_or(200.0, |b| f32::from(b.size.height));
        let travel = (height - HANDLE_H).max(0.0);
        let top = progress * travel;
        let weak = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(STRIP_W))
            .h_full()
            .py_3()
            .gap_2()
            .when(!enabled && !taking, |d| d.opacity(0.4))
            .child(
                div()
                    .id("tbar")
                    .relative()
                    .flex_1()
                    .w_full()
                    .cursor_pointer()
                    .tooltip(ui::tip(
                        "Drag to mix by hand; release at the bottom to take it. Cut, Stinger and Scene play with Take only.",
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.tbar_down(ev.position.y, cx);
                        }),
                    )
                    // the track's place, measured as it's drawn
                    .child(
                        canvas(move |b, _, _| track.set(Some(b)), |_, _, _, _| {}).absolute().size_full(),
                    )
                    // while held: the pointer followed anywhere in the window
                    .when(held, |d| {
                        d.child(
                            canvas(
                                |_, _, _| {},
                                move |_, _, window, _| {
                                    let w = weak.clone();
                                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                                        if phase == DispatchPhase::Bubble {
                                            let _ = w.update(cx, |this, cx| this.tbar_to(ev.position.y, cx));
                                        }
                                    });
                                    let w = weak.clone();
                                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                                        if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                                            let _ = w.update(cx, |this, cx| this.tbar_up(cx));
                                        }
                                    });
                                },
                            )
                            .absolute()
                            .size_0(),
                        )
                    })
                    // the groove, filled down to the handle
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(STRIP_W / 2. - 3.))
                            .w(px(6.))
                            .rounded_full()
                            .bg(tok::bg_app())
                            .border_1()
                            .border_color(tok::border())
                            .child(div().absolute().top_0().left_0().right_0().h(px(top + HANDLE_H / 2.)).rounded_full().bg(fill)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(top))
                            .left(px(2.))
                            .right(px(2.))
                            .h(px(HANDLE_H))
                            .rounded(px(4.))
                            .bg(gpui_kit::white())
                            .shadow_sm(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(ui::MONO)
                    .text_size(px(10.))
                    .text_color(if progress > 0.0 { tok::text() } else { tok::text_tertiary() })
                    .child(format!("{:.0}%", progress * 100.0)),
            )
    }

    /// The popover of a quick transition (right-click): its kind and duration, Reset and Done.
    fn quick_popover(&self, workspace: &Workspace, cx: &mut Context<Self>) -> Option<AnyElement> {
        let i = self.studio_ui.slot?;
        let t = *workspace.quick_transitions.get(i)?;
        let fresh = lightair_model::default_quick_transitions()[i];
        let index = i as u8;
        let card = div()
            .id("quick-popover")
            .w(px(232.))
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
                this.studio_ui.slot_closed = Some(Instant::now());
                this.studio_ui.slot = None;
                cx.notify();
            }))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(format!("Quick transition {}", i + 1)))
            .child(self.popover_line(
                "Type",
                self.kind_menu(
                    "quick-kind",
                    t.kind,
                    move |kind| Command::SetQuickTransition { index, settings: TransitionSettings { kind, ..t } },
                    cx,
                )
                .into_any_element(),
            ))
            .when(t.kind != TransitionKind::Cut, |d| {
                d.child(self.popover_line(
                    "Duration",
                    self.duration_field(
                        "quick-duration",
                        t.duration_ms,
                        move |duration_ms| Command::SetQuickTransition { index, settings: TransitionSettings { duration_ms, ..t } },
                        cx,
                    )
                    .into_any_element(),
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        Button::new("quick-reset")
                            .label("Reset")
                            .small()
                            .ghost()
                            .disabled(t == fresh)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.exec(Command::SetQuickTransition { index, settings: fresh }, cx)
                            })),
                    )
                    .child(Button::new("quick-done").label("Done").small().primary().on_click(cx.listener(|this, _, _, cx| {
                        this.studio_ui.slot = None;
                        cx.notify();
                    }))),
            );
        // under the quick row (its place in the column is about 330 px down)
        Some(
            div()
                .absolute()
                .top(px(330.))
                .right(px(12.))
                .size_0()
                .child(deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1))
                .into_any_element(),
        )
    }

    fn popover_line(&self, name: &'static str, control: AnyElement) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().flex_none().w(px(64.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
            .child(div().flex_1().min_w_0().child(control))
    }

    /// "Previewing transition", over the top of the stage while a preview plays.
    pub(super) fn preview_chip(&self) -> Option<AnyElement> {
        self.studio_ui.previewing.get()?;
        Some(
            div()
                .absolute()
                .top(px(10.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.))
                        .bg(tok::bg_raised())
                        .border_1()
                        .border_color(tok::border_strong())
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Previewing transition"),
                )
                .into_any_element(),
        )
    }
}
