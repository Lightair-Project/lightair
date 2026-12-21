//! The audio mixer (docs/10-audio.md): one channel strip per track, with effect list, meter,
//! fader, Cue and Mute. Meters are read from the engine's lock-free cells every frame.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{AudioMix, Bus, Command, Effect, Id, Source, Master, MixerStrip, Workspace, Route, Send, Track, kinds};
use lightair_host::meters::meters;
use serde_json::json;

use crate::studio::Studio;

mod guest;

/// What desktop audio takes, in this platform's words.
const EVERYTHING: &str = if cfg!(windows) { "Everything the PC plays" } else { "Everything the Mac plays" };
use crate::ui::{self, tok};
use crate::ui::ScrollY;

const STRIP_W: f32 = 166.0;
/// The effects list's height on a strip (the routing below it is added to this), and the least
/// it's shown at (a row and the +).
const FX_H: f32 = 76.0;
const FX_MIN: f32 = 50.0;
/// The meter area's height with the knobs, and without.
const LEVELS_H: f32 = 238.0;
const LEVELS_MIN: f32 = 142.0;
/// The source row at the foot.
const FOOT_H: f32 = 40.0;
const DB_MIN: f32 = -60.0;
const DB_MAX: f32 = 12.0;

/// Fader position (0 = bottom, 1 = top) for a dB value: linear in dB, −60…+12.
pub(crate) fn db_to_pos(db: f32) -> f32 {
    if !db.is_finite() { 0.0 } else { ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0) }
}

pub(crate) fn pos_to_db(pos: f32) -> f32 {
    if pos <= 0.001 { f32::NEG_INFINITY } else { DB_MIN + pos.clamp(0.0, 1.0) * (DB_MAX - DB_MIN) }
}

/// Meter height fraction for a level (scale 0 to −60 dBFS).
fn meter_frac(db: f32) -> f32 {
    if !db.is_finite() { 0.0 } else { ((db + 60.0) / 60.0).clamp(0.0, 1.0) }
}

/// The vocal chain new microphone tracks get (docs/10-audio.md, Voice Clarity): the engine's
/// one-knob chain (noise, expander, de-esser, EQ, compressor, limiter).
/// The commands that set the mixer up as a template. Podcasts take an interface's channels as
/// mics when there's one with more than two (a stereo USB mic isn't two people); music takes a
/// two-channel one too (vocal and instrument). Otherwise the default source.
pub fn template_command(workspace: &lightair_model::Workspace, t: lightair_model::templates::Template) -> Command {
    use lightair_model::templates::{Mics, Template};
    let least = match t {
        Template::Podcast => 3,
        Template::Music => 2,
        _ => u16::MAX,
    };
    let devices = lightair_host::devices::input_devices();
    let mics = devices
        .iter()
        .filter(|d| d.channels >= least)
        .max_by_key(|d| d.channels)
        .map(|d| Mics { kind: lightair_host::devices::DEVICE_KIND.into(), device: d.id.clone(), name: d.name.clone(), channels: d.channels })
        .unwrap_or(Mics { kind: lightair_host::devices::DEVICE_KIND.into(), device: String::new(), name: SYSTEM_DEFAULT.into(), channels: 1 });
    lightair_model::templates::apply(workspace, t, &mics)
}

pub fn voice_clarity() -> Vec<Effect> {
    lightair_model::catalog::def("audio.voice").map(|d| vec![d.create()]).unwrap_or_default()
}

/// What a mixer works on (docs/plans/live-editor-shared.md, S1): Live's workspace, or an Editor
/// project's sound seen as one (`editor::mix_doc`). The same strips, knobs, meters and menus draw
/// both; what's Live's alone (sources, routing, buses, Cue) shows only for Live.
#[derive(Clone)]
pub enum MixerDoc {
    Live(Entity<Studio>),
    Editor(WeakEntity<crate::editor::EditSession>),
}

#[derive(Clone)]
pub enum WeakMixerDoc {
    Live(WeakEntity<Studio>),
    Editor(WeakEntity<crate::editor::EditSession>),
}

/// The Editor's master strip's id (its meter's), apart from Live's master.
pub fn editor_master_id() -> Id {
    static ID: std::sync::OnceLock<Id> = std::sync::OnceLock::new();
    *ID.get_or_init(Id::new)
}

impl WeakMixerDoc {
    fn upgrade(&self) -> Option<MixerDoc> {
        match self {
            WeakMixerDoc::Live(s) => s.upgrade().map(MixerDoc::Live),
            WeakMixerDoc::Editor(e) => Some(MixerDoc::Editor(e.clone())),
        }
    }
}

impl MixerDoc {
    fn live(&self) -> bool {
        matches!(self, MixerDoc::Live(_))
    }

    fn downgrade(&self) -> WeakMixerDoc {
        match self {
            MixerDoc::Live(s) => WeakMixerDoc::Live(s.downgrade()),
            MixerDoc::Editor(e) => WeakMixerDoc::Editor(e.clone()),
        }
    }

    pub fn workspace(&self, cx: &App) -> Arc<Workspace> {
        match self {
            MixerDoc::Live(s) => s.read(cx).workspace().clone(),
            MixerDoc::Editor(e) => {
                e.upgrade().map_or_else(|| Arc::new(Workspace::new("")), |e| e.read(cx).mixer_workspace())
            }
        }
    }

    /// What it shows changed: the workspace (or project) and the selected track.
    fn seen(&self, cx: &App) -> (u64, Option<Id>) {
        match self {
            MixerDoc::Live(s) => {
                let s = s.read(cx);
                (s.workspace_changes(), s.selected_track)
            }
            MixerDoc::Editor(e) => e.upgrade().map_or((0, None), |e| (e.read(cx).mixer_revision(), None)),
        }
    }

    fn selected_track(&self, cx: &App) -> Option<Id> {
        match self {
            MixerDoc::Live(s) => s.read(cx).selected_track,
            MixerDoc::Editor(_) => None,
        }
    }

    fn select_track(&self, id: Option<Id>, cx: &mut App) {
        if let MixerDoc::Live(s) = self {
            s.update(cx, |s, cx| {
                s.selected_object = None;
                s.select_track(id);
                cx.notify();
            });
        }
    }

    fn execute(&self, cmd: Command, cx: &mut App) {
        match self {
            MixerDoc::Live(s) => s.update(cx, |s, cx| {
                let _ = s.execute(cmd, cx);
            }),
            MixerDoc::Editor(e) => {
                let _ = e.update(cx, |e, cx| e.mixer_execute(cmd, cx));
            }
        }
    }

    fn begin_gesture(&self, cx: &mut App) {
        match self {
            MixerDoc::Live(s) => s.update(cx, |s, _| s.begin_gesture()),
            MixerDoc::Editor(e) => {
                let _ = e.update(cx, crate::number_field::Host::begin_gesture);
            }
        }
    }

    fn end_gesture(&self, cx: &mut App) {
        match self {
            MixerDoc::Live(s) => s.update(cx, |s, cx| {
                s.end_gesture();
                cx.notify();
            }),
            MixerDoc::Editor(e) => {
                let _ = e.update(cx, crate::number_field::Host::end_gesture);
            }
        }
    }

    /// An effect opened (its settings), or the catalog asked for to add one.
    fn request(&self, req: crate::studio::UiRequest, cx: &mut App) {
        match self {
            MixerDoc::Live(s) => s.update(cx, |s, cx| {
                s.ui_request = Some(req);
                cx.notify();
            }),
            MixerDoc::Editor(e) => {
                let _ = e.update(cx, |e, cx| e.mixer_request(req, cx));
            }
        }
    }
}

pub struct MixerPanel {
    doc: MixerDoc,
    faders: Rc<RefCell<HashMap<Id, Bounds<Pixels>>>>,
    dragging: Option<Id>,
    /// The small sliders (pan, trim, sends): where each is, and the one being dragged.
    knobs: Rc<RefCell<HashMap<Knob, Bounds<Pixels>>>>,
    knob_drag: Option<KnobDrag>,
    /// Each strip's routing section height (measured as it's drawn): every strip's top is as
    /// tall as the tallest, so meters and faders line up across the mixer.
    sections: Rc<RefCell<HashMap<Id, f32>>>,
    /// The panel's height (measured as it's drawn): short panels get compact strips.
    panel_h: Rc<std::cell::Cell<f32>>,
    /// How far each part a short panel hides is shown (the effects, the routing, the knobs):
    /// they grow and fade in, or shrink and fade out, rather than pop.
    reveal: [crate::ui::motion::Eased; 3],
    /// A knob's height (its name, dial and value; measured as it's drawn): where the column of
    /// knobs stacks them.
    rotary_h: Rc<std::cell::Cell<f32>>,
    /// A strip's name being edited.
    renaming: Option<crate::rows::Renaming>,
    /// Where each strip's meter is drawn (the meter overlay paints the levels there).
    spots: Spots,
    /// The window's native layer (macOS: meters drawn there, under the UI).
    native: crate::native_preview::Shared,
    add_track_menu: bool,
    /// When a click outside last closed the add menu (that click on + mustn't reopen it).
    menu_closed: Option<Instant>,
    focus: FocusHandle,
    /// The workspace (its pointer) and the selected track as last drawn.
    seen: (u64, Option<Id>),
    /// Only this track's strip (the Editor's sound Track Inspector).
    only: Option<Id>,
}

impl MixerPanel {
    pub fn new(doc: MixerDoc, native: crate::native_preview::Shared, cx: &mut Context<Self>) -> Self {
        // drawn again only when what it shows changed: the workspace or the selected track (the
        // studio also notifies every second while live)
        let observe = |this: &mut Self, cx: &mut Context<Self>| {
            let seen = this.doc.seen(cx);
            if std::mem::replace(&mut this.seen, seen) != seen {
                cx.notify();
            }
        };
        match &doc {
            MixerDoc::Live(studio) => cx.observe(studio, move |this, _, cx| observe(this, cx)).detach(),
            MixerDoc::Editor(e) => {
                if let Some(e) = e.upgrade() {
                    cx.observe(&e, move |this, _, cx| observe(this, cx)).detach();
                }
            }
        }
        // a device's name (the strips' sources) found again
        crate::slow::watch(cx);
        // (the Editor makes its mixer while it draws: it can't be read then; its first change
        // after draws the mixer again)
        let seen = if doc.live() { doc.seen(cx) } else { (u64::MAX, None) };
        Self {
            seen,
            doc,
            faders: Rc::default(),
            dragging: None,
            knobs: Rc::default(),
            knob_drag: None,
            sections: Rc::default(),
            panel_h: Rc::default(),
            // the knobs travel across the strip; the sections grow in place
            reveal: [
                crate::ui::motion::Eased::new(1.0),
                crate::ui::motion::Eased::new(1.0),
                crate::ui::motion::Eased::new(1.0).with(crate::ui::motion::SLOW, crate::ui::motion::Curve::InOut),
            ],
            rotary_h: Rc::new(std::cell::Cell::new(56.0)),
            renaming: None,
            spots: Rc::default(),
            native,
            add_track_menu: false,
            menu_closed: None,
            focus: cx.focus_handle(),
            only: None,
        }
    }

    /// The panel showing only track `id`'s strip.
    pub fn only(mut self, id: Id) -> Self {
        self.only = Some(id);
        self
    }

    pub fn toggle_add_track(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_closed.take().is_some_and(|t| t.elapsed().as_millis() < 300) {
            return;
        }
        self.add_track_menu = !self.add_track_menu;
        cx.notify();
    }

    /// The strips as this mixer shows them: Live's all; the Editor's without what's Live's alone
    /// (Cue, a track's trim stays, its routing is the master's), with Solo, and its master
    /// without effects or trim (the Editor has its fader only).
    fn views(&self, workspace: &Workspace) -> Vec<StripView> {
        let mut v = strip_views(workspace);
        if !self.doc.live() {
            for s in &mut v {
                s.cue = None;
                s.guest = None;
                // (a track's colour is its timeline track's)
                if !matches!(s.kind, MixerStrip::Track(_)) {
                    s.color = None;
                }
                if let MixerStrip::Track(id) = s.kind {
                    s.solo = workspace.track(id).map(|t| t.solo);
                } else {
                    s.trim = None;
                    s.effects.clear();
                }
                // (its own meter: Live's master meter is Program's)
                if s.kind == MixerStrip::Master {
                    s.id = editor_master_id();
                }
            }
        }
        if let Some(only) = self.only {
            v.retain(|s| s.kind == MixerStrip::Track(only));
        }
        v
    }

    fn exec(&self, cmd: Command, cx: &mut Context<Self>) {
        self.doc.execute(cmd, cx);
    }

    fn fader_to(&self, track: Id, y: Pixels, cx: &mut Context<Self>) {
        let Some(b) = self.faders.borrow().get(&track).copied() else { return };
        let top = f32::from(b.origin.y);
        let h = f32::from(b.size.height).max(1.0);
        let pos = 1.0 - ((f32::from(y) - top) / h).clamp(0.0, 1.0);
        let db = (pos_to_db(pos) * 2.0).round() / 2.0;
        let workspace = self.doc.workspace(cx);
        let kind = if track == editor_master_id() { Some(MixerStrip::Master) } else { MixerStrip::find(&workspace, track) };
        if let Some(cmd) = kind.and_then(|k| volume_cmd(&workspace, k, db)) {
            self.exec(cmd, cx);
        }
    }

    fn add_track(
        &mut self,
        name: &str,
        kind: &str,
        settings: serde_json::Value,
        effects: Vec<Effect>,
        cx: &mut Context<Self>,
    ) {
        self.add_track_menu = false;
        let source = Source::new(name, kind, settings);
        let mut track = Track::new(name, source.id);
        track.effects = effects;
        let cmd = Command::Batch {
            label: format!("Add {name} track"),
            commands: vec![Command::AddSource { source }, Command::AddTrack { track, index: None }],
        };
        self.exec(cmd, cx);
    }
}

impl Render for MixerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.doc.workspace(cx);
        let mut strips = Vec::new();
        // Program, pinned to the right edge (the others scroll beside it)
        let mut master = None;
        let views = self.views(&workspace);
        self.sections.borrow_mut().retain(|id, _| views.iter().any(|v| v.id == *id));
        let layout = Layout::fit(self.panel_h.get(), self.sections.borrow().values().copied().fold(0.0, f32::max));
        // what the layout shows or hides moves there (not before the panel's been measured)
        let now = Instant::now();
        let animate = self.panel_h.get() >= 1.0;
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        let targets = [on(layout.fx_h > 0.0), on(layout.routing), on(layout.knobs)];
        let [fx, routing, knobs] = std::array::from_fn(|k| {
            let r = &mut self.reveal[k];
            if animate {
                r.toward(targets[k], now)
            } else {
                r.jump(targets[k]);
                targets[k]
            }
        });
        let reveal = Reveal { fx, routing, knobs };
        if self.reveal.iter().any(|f| f.moving(now)) {
            window.request_animation_frame();
        }
        for (i, view) in views.iter().enumerate() {
            let strip = self.strip(i, view, layout, reveal, cx);
            let menu = StripMenu::of(&workspace, view);
            let is_master = view.kind == MixerStrip::Master;
            if i > 0 && !is_master && views[i - 1].kind_order() != view.kind_order() {
                // buses and mixes each start a group
                strips.push(div().flex_none().w(px(1.)).h_full().bg(tok::border()).into_any_element());
            }
            let el = div()
                    .id(("strip-menu", i))
                    .flex_none()
                    .h_full()
                    .child(strip)
                    .on_mouse_down(MouseButton::Right, {
                        let (doc, id) = (self.doc.downgrade(), view.id);
                        move |_, _, cx| {
                            if let Some(d) = doc.upgrade() {
                                d.select_track(Some(id), cx);
                            }
                        }
                    })
                    .context_menu({
                        let f = strip_menu(self.doc.downgrade(), cx.entity().downgrade(), menu);
                        move |m, window, cx| f(m, window, cx)
                    })
                    .into_any_element();
            if is_master {
                master = Some(el);
            } else {
                strips.push(el);
            }
        }
        self.spots.borrow_mut().retain(|id, _| views.iter().any(|v| v.id == *id));

        let panel_h = self.panel_h.clone();
        let me = cx.entity().downgrade();
        let native = crate::native_preview::on() && self.doc.live();
        let (spots, holes_spots) = (self.spots.clone(), self.spots.clone());
        let native_ref = self.native.clone();
        div()
            .id("mixer")
            .flex()
            .flex_col()
            .size_full()
            .child(
                canvas(
                    move |b, _, cx| {
                        // the strips are laid out for this height: a new one lays them out again
                        let h = f32::from(b.size.height);
                        if (panel_h.get() - h).abs() > 0.5 {
                            panel_h.set(h);
                            redraw(me.clone(), cx);
                        }
                    },
                    move |b, _, window, _| {
                    // the panel's own background, around the natively drawn meters
                    if native {
                        let holes: Vec<Bounds<Pixels>> = holes_spots.borrow().values().flat_map(|s| s.holes()).collect();
                        paint_except(window, b, &holes, tok::bg_panel(), px(0.));
                    }
                    },
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                if let Some(track) = this.dragging {
                    this.fader_to(track, ev.position.y, cx);
                }
                match this.knob_drag {
                    Some(KnobDrag::Slide(knob)) => this.knob_to(knob, ev.position.x, cx),
                    Some(KnobDrag::Turn { knob, y0, v0 }) => {
                        // a full sweep over 160 px of travel, up to turn right
                        let (lo, hi) = knob.range();
                        let v = (v0 + (y0 - f32::from(ev.position.y)) / 160.0 * (hi - lo)).clamp(lo, hi);
                        this.knob_value(knob, v, cx);
                    }
                    None => {}
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drag(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drag(cx)))
            .relative()
            // last laid out: the meters go where the strips left room for them
            .when(native, |d| {
                d.child(
                    canvas(
                        move |_, _, _| {
                            let places: Vec<(Id, crate::native_preview::MeterPlace)> =
                                spots.borrow().iter().filter_map(|(id, s)| s.place().map(|p| (*id, p))).collect();
                            if let Some(n) = native_ref.borrow_mut().as_mut() {
                                n.place_meters(&places);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("strips")
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .scroll_xy("strips")
                                    .children(strips)
                                    .when(workspace.tracks.is_empty(), |d| {
                                        d.child(div().text_color(tok::text_tertiary()).child("No tracks"))
                                    }),
                            )
                            // strips that run on past the master fade out at the edge (they scroll
                            // sideways): never half a strip cut off hard
                            .when(master.is_some(), |d| {
                                d.child(
                                    div().absolute().top_0().bottom_0().right_0().w(px(64.)).bg(linear_gradient(
                                        90.,
                                        linear_color_stop(tok::bg_panel().opacity(0.0), 0.0),
                                        linear_color_stop(tok::bg_panel(), 1.0),
                                    )),
                                )
                            }),
                    )
                    .when_some(master, |d, m| {
                        d.child(
                            div()
                                .id("master-strip")
                                .flex()
                                .flex_none()
                                .px_3()
                                .py_2()
                                .border_l_1()
                                .border_color(tok::border())
                                .scroll_y("master-strip")
                                .child(m),
                        )
                    }),
            )
            .when(self.add_track_menu, |d| d.child(self.add_menu(cx)))
    }
}

impl MixerPanel {
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        let knob = self.knob_drag.take().is_some();
        if self.dragging.take().is_some() || knob {
            self.doc.end_gesture(cx);
        }
    }

    /// The add menu: a card under the panel's + button, in two columns (what a track listens to,
    /// and the mixer's own strips and templates). Any click outside closes it.
    fn add_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        fn heading(label: &'static str) -> Div {
            div()
                .px_2()
                .pt_1()
                .pb_1()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text_tertiary())
                .child(label.to_uppercase())
        }
        fn entry(id: impl Into<ElementId>, icon: &str, title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Stateful<Div> {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2p5()
                .px_2()
                .py_1p5()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|d| d.bg(tok::bg_selected()))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded(px(7.))
                        .bg(tok::bg_raised())
                        .child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary())),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(12.)).text_color(tok::text()).truncate().child(title.into()))
                        .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).truncate().child(detail.into())),
                )
        }
        let column = || div().flex().flex_col().gap_0p5().flex_1().min_w_0();

        let sources = column()
            .child(heading("Sources"))
            .child(entry("add-mic", "mic", "Audio input", "Any mic or audio interface").on_click(cx.listener(
                |this, _, _, cx| {
                    // captured by the engine directly (low latency)
                    this.add_track(SYSTEM_DEFAULT, lightair_host::devices::DEVICE_KIND, json!({"device": ""}), voice_clarity(), cx)
                },
            )))
            .child(entry("add-desktop", "volume-2", "Desktop audio", EVERYTHING).on_click(cx.listener(
                |this, _, _, cx| this.add_track("Desktop audio", kinds::DESKTOP_AUDIO, json!({}), vec![], cx),
            )))
            .child(entry("add-app", "app-window", "App audio", "One app: a game, music, a call").on_click(cx.listener(
                |this, _, _, cx| this.add_track("App audio", kinds::APP_AUDIO, json!({}), vec![], cx),
            )));

        let mixer = column()
            .child(heading("Mixer"))
            .child(entry("add-bus", "group", "Bus", "Group tracks, or share a reverb").on_click(cx.listener(
                |this, _, _, cx| {
                    this.add_track_menu = false;
                    let bus = crate::shell::mixer_props::new_bus(&this.doc.workspace(cx));
                    let id = bus.id;
                    this.exec(Command::AddBus { bus, index: None }, cx);
                    this.doc.select_track(Some(id), cx);
                },
            )))
            .child(entry("add-mix", "split", "Mix", "Headphones, VOD, a call's mix-minus").on_click(cx.listener(
                |this, _, _, cx| {
                    this.add_track_menu = false;
                    let mix = crate::shell::mixer_props::new_mix(&this.doc.workspace(cx));
                    let id = mix.id;
                    this.exec(Command::AddMix { mix }, cx);
                    this.doc.select_track(Some(id), cx);
                },
            )))
            .child(div().mx_2().my_1().h(px(1.)).bg(tok::border()))
            .child(entry("add-template", "layout-template", "Templates…", "A mixer set up for your show").on_click(
                cx.listener(|this, _, window, cx| {
                    this.add_track_menu = false;
                    window.dispatch_action(Box::new(crate::shell::OpenAudioSettings), cx);
                    cx.notify();
                }),
            ));

        // pinned under the + button, above everything, kept inside the window
        let card = div()
                    .id("add-menu")
                    .w(px(500.))
                    .flex()
                    .gap_1()
                    .p_1p5()
                    .rounded(px(12.))
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.add_track_menu = false;
                        this.menu_closed = Some(Instant::now());
                        cx.notify();
                    }))
                    .child(sources)
                    .child(div().w(px(1.)).my_1().bg(tok::border()))
                    .child(mixer);
        div().absolute().top(px(4.)).right(px(10.)).size_0().child(deferred(
            anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(card),
        ))
    }

    /// Sets a small slider from where the pointer is along it.
    fn knob_to(&self, knob: Knob, x: Pixels, cx: &mut Context<Self>) {
        let Some(b) = self.knobs.borrow().get(&knob).copied() else { return };
        let frac = ((f32::from(x) - f32::from(b.origin.x)) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0);
        let (lo, hi) = knob.range();
        self.knob_value(knob, lo + frac * (hi - lo), cx);
    }

    /// Sets a knob or slider to `v` (rounded to its step; pan catches the centre).
    fn knob_value(&self, knob: Knob, v: f32, cx: &mut Context<Self>) {
        let v = match knob {
            // the centre catches
            Knob::Pan(_) if v.abs() < 0.04 => 0.0,
            Knob::Pan(_) => (v * 100.0).round() / 100.0,
            _ => (v * 2.0).round() / 2.0,
        };
        let workspace = self.doc.workspace(cx);
        if let Some(cmd) = knob.set(&workspace, v) {
            self.exec(cmd, cx);
        }
    }

    /// A small horizontal slider: a thin track filled from its centre (or left end), a dot.
    /// Drag or click to set; double-click resets.
    fn mini(&self, id: usize, knob: Knob, value: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let (lo, hi) = knob.range();
        let frac = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
        let origin = if knob.centred() { ((0.0 - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
        let (from, to) = (origin.min(frac), origin.max(frac));
        let knobs = self.knobs.clone();
        div()
            .id(("mini", id))
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(16.))
            .cursor_pointer()
            .child(
                canvas(
                    move |b, _, _| {
                        knobs.borrow_mut().insert(knob, b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(div().absolute().left_0().right_0().top(px(6.5)).h(px(3.)).rounded_full().bg(tok::bg_app()))
            .child(
                div()
                    .absolute()
                    .left(relative(from))
                    .w(relative(to - from))
                    .top(px(6.5))
                    .h(px(3.))
                    .rounded_full()
                    .bg(tok::text_secondary()),
            )
            .when(knob.centred(), |d| {
                d.child(div().absolute().left(relative(origin)).top(px(4.)).w(px(1.)).h(px(8.)).bg(tok::text_tertiary()))
            })
            .child(
                div()
                    .absolute()
                    .left(relative(frac))
                    .ml(px(-5.))
                    .top(px(3.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(tok::text())
                    .border_1()
                    .border_color(tok::bg_app()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        let workspace = this.doc.workspace(cx);
                        if let Some(cmd) = knob.set(&workspace, knob.reset()) {
                            this.exec(cmd, cx);
                        }
                        return;
                    }
                    this.doc.begin_gesture(cx);
                    this.knob_drag = Some(KnobDrag::Slide(knob));
                    this.knob_to(knob, ev.position.x, cx);
                }),
            )
    }

    /// Edits a strip's name in place (Enter or clicking away keeps it; Escape doesn't).
    pub fn start_rename(&mut self, strip: MixerStrip, window: &mut Window, cx: &mut Context<Self>) {
        if strip == MixerStrip::Master {
            return;
        }
        let workspace = self.doc.workspace(cx);
        let Some(name) = self.views(&workspace).into_iter().find(|v| v.kind == strip).map(|v| v.name) else { return };
        self.renaming = Some(crate::rows::Renaming::open(
            crate::rows::RowTarget::Strip(strip),
            &name,
            window,
            cx,
            |this, commit, _, cx| this.finish_rename(commit, cx),
        ));
        cx.notify();
    }

    fn finish_rename(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(r) = self.renaming.take() else { return };
        let workspace = self.doc.workspace(cx);
        if commit && let Some(cmd) = r.command(&workspace, cx) {
            self.exec(cmd, cx);
        }
        cx.notify();
    }

    /// A strip's routing section, its height noted for lining the strips up.
    fn measured(&self, id: Id, section: Div, me: WeakEntity<Self>) -> Div {
        let sections = self.sections.clone();
        section.relative().flex_none().child(
            canvas(
                move |b, _, cx| {
                    let h = f32::from(b.size.height);
                    let mut s = sections.borrow_mut();
                    if s.get(&id).is_none_or(|old| (old - h).abs() > 0.5) {
                        s.insert(id, h);
                        redraw(me.clone(), cx);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
    }

    /// A mix's output: its own only, or into Program too (an effects return).
    fn mix_output(&self, i: usize, id: Id, on: bool, workspace: &Workspace, cx: &mut Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        // REC: the mix to a sound file of its own (the flag of what Record records now)
        let raw = workspace.outputs.recording.raw;
        let rec = workspace.audio.mix(id).is_some_and(|m| if raw { m.record_raw } else { m.record });
        let rec_chip = div()
            .id(("mix-rec", i))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .h(px(20.))
            .rounded(px(4.))
            .border_1()
            .border_color(if rec { tok::error() } else { tok::border_strong() })
            .bg(if rec { tok::error() } else { tok::bg_app() })
            .text_size(px(9.5))
            .font_weight(FontWeight::BOLD)
            .text_color(if rec { tok::text_inverse() } else { tok::text_secondary() })
            .cursor_pointer()
            .child("REC")
            .tooltip(move |w, cx| {
                gpui_kit::component::tooltip::Tooltip::new(if raw {
                    "Record this mix to its own sound file in raw recordings"
                } else {
                    "Record this mix to its own sound file"
                })
                .build(w, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let p = this.doc.workspace(cx);
                if let Some(m) = p.audio.mix(id) {
                    let mut mix = m.clone();
                    if p.outputs.recording.raw {
                        mix.record_raw = !mix.record_raw;
                    } else {
                        mix.record = !mix.record;
                    }
                    this.exec(Command::UpdateMix { mix }, cx);
                }
            }));
        let button = gpui_kit::component::button::Button::new(("mix-out", i))
            .label(if on { "→ Program + own output" } else { "→ Own output" })
            .xsmall()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (to, label) in [(false, "Its own output only"), (true, "Into Program too")] {
                    let me = me.clone();
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(label).checked(to == on).on_click(
                        move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| {
                                    let p = this.doc.workspace(cx);
                                    if let Some(m) = p.audio.mix(id) {
                                        let mix = AudioMix { to_program: to, ..m.clone() };
                                        this.exec(Command::UpdateMix { mix }, cx);
                                    }
                                });
                            }
                        },
                    ));
                }
                menu
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(tok::border())
            .child(button)
            .when(self.doc.live(), |d| d.child(div().flex().child(rec_chip)))
    }

    /// A rotary knob: its name, the knob (an arc from its centre or left end to the value, and
    /// a pointer), and the value. Drag up or down to turn; double-click resets.
    #[allow(clippy::too_many_arguments)]
    fn rotary(&self, id: usize, knob: Knob, value: f32, name: &'static str, text: String, dial_w: f32, cx: &mut Context<Self>) -> Div {
        let (lo, hi) = knob.range();
        let frac = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
        let origin = if knob.centred() { ((0.0 - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
        let (track, fill, pointer) = (tok::bg_app(), tok::accent_primary(), tok::text());
        let sweep = 135f32.to_radians();
        let angle = move |f: f32| -sweep + f * 2.0 * sweep;
        // the arc just inside the dial's edge, the pointer from the middle to inside the face
        let radius = dial_w / 2.0 - 1.5;
        let dial = div()
            .id(("knob", id))
            .relative()
            .size(px(dial_w))
            .cursor(CursorStyle::ResizeUpDown)
            .child(
                div()
                    .absolute()
                    .top(px(5.))
                    .left(px(5.))
                    .size(px(dial_w - 10.0))
                    .rounded_full()
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong()),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let (cx0, cy0) = (
                            f32::from(b.origin.x) + f32::from(b.size.width) / 2.0,
                            f32::from(b.origin.y) + f32::from(b.size.height) / 2.0,
                        );
                        let at = |a: f32, r: f32| point(px(cx0 + r * a.sin()), px(cy0 - r * a.cos()));
                        let arc = |from: f32, to: f32, colour: Hsla, window: &mut Window| {
                            let (a, z) = (angle(from.min(to)), angle(from.max(to)));
                            let steps = (((z - a) / 0.08).ceil() as usize).max(1);
                            let mut path = PathBuilder::stroke(px(2.5));
                            path.move_to(at(a, radius));
                            for k in 1..=steps {
                                path.line_to(at(a + (z - a) * k as f32 / steps as f32, radius));
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, colour);
                            }
                        };
                        arc(0.0, 1.0, track, window);
                        if (frac - origin).abs() > 0.002 {
                            arc(origin, frac, fill, window);
                        }
                        let mut path = PathBuilder::stroke(px(2.));
                        path.move_to(at(angle(frac), 3.0));
                        path.line_to(at(angle(frac), radius - 4.5));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, pointer);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        this.knob_value(knob, knob.reset(), cx);
                        return;
                    }
                    this.doc.begin_gesture(cx);
                    this.knob_drag = Some(KnobDrag::Turn { knob, y0: f32::from(ev.position.y), v0: value });
                }),
            )
            .tooltip(move |w, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Drag up or down; double-click resets").build(w, cx)
            });
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(div().text_size(px(8.5)).font_weight(FontWeight::BOLD).text_color(tok::text_tertiary()).child(name))
            .child(dial)
            .child(div().text_size(px(9.5)).font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(text))
    }

    /// A track's or bus's place in the mix, on the strip: output, polarity, mono, recording,
    /// sends (pan and trim are knobs by the fader).
    fn channel(&self, i: usize, view: &StripView, ch: &Channel, workspace: &Workspace, cx: &mut Context<Self>) -> Div {
        let id = view.id;
        let label = |text: &'static str| {
            div()
                .w(px(30.))
                .flex_none()
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text_tertiary())
                .child(text)
        };

        // output
        let route_name = match ch.route {
            Route::Master => "Master".to_string(),
            Route::Bus(b) => workspace.audio.bus(b).map_or("Bus".into(), |b| b.name.clone()),
            Route::None => "Sends only".into(),
        };
        let mut routes = vec![(Route::Master, "Master".to_string())];
        routes.extend(workspace.audio.buses.iter().filter(|b| b.id != id).map(|b| (Route::Bus(b.id), b.name.clone())));
        routes.push((Route::None, "Sends only".into()));
        let (me, current) = (cx.entity().downgrade(), ch.route);
        let output = gpui_kit::component::button::Button::new(("strip-route", i))
            .label(format!("→ {route_name}"))
            .xsmall()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (r, name) in routes.clone() {
                    let me = me.clone();
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(name).checked(r == current).on_click(
                        move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| {
                                    let p = this.doc.workspace(cx);
                                    if let Some(cmd) = strip_update(&p, id, |f| *f.route = r) {
                                        this.exec(cmd, cx);
                                    }
                                });
                            }
                        },
                    ));
                }
                menu
            });

        let mut col = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(tok::border())
            // (routing is Live's: the Editor's tracks all go to its master)
            .when(self.doc.live(), |d| d.child(output));

        // switches
        let chip = |key: &'static str, text: &'static str, tip: &'static str, on: bool, on_bg: Hsla| {
            div()
                .id((key, i))
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .h(px(20.))
                .rounded(px(4.))
                .border_1()
                .border_color(if on { on_bg } else { tok::border_strong() })
                .bg(if on { on_bg } else { tok::bg_app() })
                .text_size(px(9.5))
                .font_weight(FontWeight::BOLD)
                .text_color(if on { tok::text_inverse() } else { tok::text_secondary() })
                .cursor_pointer()
                .child(text)
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
        };
        let toggle = move |f: fn(StripFields)| {
            move |this: &mut MixerPanel, _: &ClickEvent, _: &mut Window, cx: &mut Context<MixerPanel>| {
                cx.stop_propagation();
                let p = this.doc.workspace(cx);
                if let Some(cmd) = strip_update(&p, id, f) {
                    this.exec(cmd, cx);
                }
            }
        };
        let mut switches = div().flex().gap_1();
        if let Some(invert) = ch.invert {
            switches = switches.child(
                chip("ch-invert", "Ø", "Polarity (flip the waveform)", invert, tok::accent_primary())
                    .on_click(cx.listener(toggle(|f| if let Some(v) = f.invert { *v = !*v }))),
            );
        }
        if let Some(mono) = ch.mono {
            switches = switches.child(
                chip("ch-mono", "MONO", "Sum to mono", mono, tok::accent_primary())
                    .on_click(cx.listener(toggle(|f| if let Some(v) = f.mono { *v = !*v }))),
            );
        }
        if self.doc.live() {
            switches = switches.child(
                chip(
                    "ch-rec",
                    "REC",
                    if workspace.outputs.recording.raw {
                        "Its own sound file in raw recordings (every track's is, unless turned off)"
                    } else {
                        "Its own sound file beside the recording (the video has the master inside)"
                    },
                    ch.record,
                    tok::error(),
                )
                    .on_click(cx.listener(toggle(|f| *f.record = !*f.record))),
            );
        }
        col = col.child(switches);

        // sends
        if !workspace.audio.mixes.is_empty() {
            col = col.child(label("SENDS").w_full().pt_0p5());
            for (n, mix) in workspace.audio.mixes.iter().enumerate() {
                let send = ch.sends.iter().find(|s| s.mix == mix.id).copied();
                let mix_id = mix.id;
                let mut row = div().flex().items_center().gap_1().h(px(18.)).child(
                    div()
                        .id(("send-dot", i * 64 + n))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(14.))
                        .cursor_pointer()
                        .child(div().size(px(7.)).rounded_full().bg(if send.is_some() { tok::ok() } else { tok::text_tertiary() }))
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(if send.is_some() { "Stop sending" } else { "Send to this mix" })
                                .build(w, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let p = this.doc.workspace(cx);
                            let cmd = strip_update(&p, id, |f| {
                                if f.sends.iter().any(|s| s.mix == mix_id) {
                                    f.sends.retain(|s| s.mix != mix_id);
                                } else {
                                    f.sends.push(Send { mix: mix_id, level_db: 0.0, pre_fader: false });
                                }
                            });
                            if let Some(cmd) = cmd {
                                this.exec(cmd, cx);
                            }
                        })),
                );
                row = row.child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(if send.is_some() { tok::text() } else { tok::text_tertiary() })
                        .child(mix.name.clone()),
                );
                match send {
                    Some(s) => {
                        let pre = s.pre_fader;
                        row = row
                            .child(self.mini(i * 64 + 8 + n, Knob::Send(id, mix_id), s.level_db, cx))
                            .child(
                                div()
                                    .id(("send-pre", i * 64 + n))
                                    .flex_none()
                                    .px_1()
                                    .rounded(px(3.))
                                    .text_size(px(8.5))
                                    .font_weight(FontWeight::BOLD)
                                    .cursor_pointer()
                                    .bg(if pre { tok::bg_selected() } else { tok::bg_app() })
                                    .text_color(if pre { tok::text() } else { tok::text_tertiary() })
                                    .child(if pre { "PRE" } else { "POST" })
                                    .tooltip(|w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            "Before the fader (a monitor mix the fader doesn't change) or after it",
                                        )
                                        .build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let p = this.doc.workspace(cx);
                                        let cmd = strip_update(&p, id, |f| {
                                            for x in f.sends.iter_mut().filter(|x| x.mix == mix_id) {
                                                x.pre_fader = !x.pre_fader;
                                            }
                                        });
                                        if let Some(cmd) = cmd {
                                            this.exec(cmd, cx);
                                        }
                                    })),
                            );
                    }
                    None => row = row.child(div().flex_1()),
                }
                col = col.child(row);
            }
        }
        col
    }

    fn strip(
        &self,
        i: usize,
        view: &StripView,
        layout: Layout,
        reveal: Reveal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Layout { fx_h, section, levels_h, .. } = layout;
        // as shown now: a part on its way in or out is part of its height, and faded as much
        let fx_h = reveal.fx * fx_h.max(FX_MIN);
        let routing_h = reveal.routing * section;
        let knobs = reveal.knobs;
        // the room the strip keeps is where it's going, not where it is: a part on its way out
        // gives way (it squeezes, the controls slide down within what's left), so a strip never
        // grows past the panel and pushes its source off the bottom while something settles
        let levels_min = if layout.knobs { LEVELS_H } else { LEVELS_MIN };
        let settled_h = if layout.fx_h > 0.0 { layout.fx_h } else { 0.0 } + if layout.routing { section } else { 0.0 };
        let id = view.id;
        let kind = view.kind;
        let (muted, cue, volume) = (view.muted, view.cue, view.volume_db);
        let selected = self.doc.selected_track(cx) == Some(id);
        let workspace = self.doc.workspace(cx);
        let unity = volume_cmd(&workspace, kind, 0.0);
        let mute = mute_cmd(&workspace, kind, !muted);
        let doc = self.doc.downgrade();
        let request = move |req: crate::studio::UiRequest, cx: &mut App| {
            if let Some(d) = doc.upgrade() {
                d.request(req, cx);
            }
        };

        // ---- header: the name, and its menu
        let menu = strip_menu(self.doc.downgrade(), cx.entity().downgrade(), StripMenu::of(&workspace, view));
        // the name is centred on the strip; the tag, effect count (left) and menu (right) sit
        // over equal margins either side of it
        // (the effects' count in the header while they're hidden, fading as they come in)
        let fx_chip = reveal.fx < 1.0 && !view.effects.is_empty();
        let left_w: f32 = if view.badge.is_some() { 26.0 } else { 0.0 } + if fx_chip { 34.0 } else { 0.0 };
        let side = left_w.max(24.0) + 6.0;
        let (head_bg, head_fg) = match view.color {
            Some(c) => {
                let bg = strip_colour(c);
                (Some(bg), if luminance(c) > 0.6 { tok::bg_app() } else { gpui_kit::white() })
            }
            None => (None, tok::text()),
        };
        let name_el = match self.renaming.as_ref().filter(|r| r.target == crate::rows::RowTarget::Strip(kind)) {
            Some(r) => div()
                .id(("strip-rename", i))
                .w_full()
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        this.finish_rename(false, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(gpui_kit::component::input::Input::new(&r.input).xsmall())
                .into_any_element(),
            None => div()
                .id(("strip-name", i))
                .min_w_0()
                .text_center()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(head_fg)
                .truncate()
                // a guest: a small person mark by the name
                .when(view.guest.is_some(), |d| {
                    d.flex().items_center().justify_center().gap_1().child(ui::icon("user").size(px(12.)).text_color(head_fg.opacity(0.7)).flex_none())
                })
                .child(div().min_w_0().truncate().child(view.name.clone()))
                .when(kind != MixerStrip::Master, |d| {
                    d.on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.click_count() == 2 {
                            cx.stop_propagation();
                            this.start_rename(kind, window, cx);
                        }
                    }))
                })
                .into_any_element(),
        };
        let mut left = div().flex().items_center().gap_1().pl_1();
        if let Some(b) = view.badge {
            left = left.child(
                div()
                    .text_size(px(8.5))
                    .font_weight(FontWeight::BOLD)
                    .whitespace_nowrap()
                    .text_color(if head_bg.is_some() { head_fg.opacity(0.7) } else { tok::text_tertiary() })
                    .child(b),
            );
        }
        if fx_chip {
            // compact: how many effects are on (they open in the Inspector)
            let on = view.effects.iter().filter(|e| e.2).count();
            let first = view.effects[0].0;
            let open = request.clone();
            left = left.child(
                div()
                    .id(("strip-fx-count", i))
                    .flex_none()
                    .px_1()
                    .rounded(px(3.))
                    .text_size(px(9.))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .bg(if on > 0 { tok::bg_selected() } else { tok::bg_app() })
                    .text_color(if on > 0 { tok::text_secondary() } else { tok::text_tertiary() })
                    .child(format!("FX {on}"))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open(crate::studio::UiRequest::OpenEffect(kind, first), cx);
                    }),
            );
        }
        let header = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .pr_1()
            .border_b_1()
            .border_color(tok::border())
            // the strip's corners (8, inside its 1 px border): a colour doesn't poke out of them
            .rounded_t(px(7.))
            .when_some(head_bg, |d, bg| d.bg(bg))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(side))
                    .child(name_el),
            )
            .child(left)
            .child(div().flex_1())
            .child(
                gpui_kit::component::button::Button::new(("strip-chevron", i))
                    .icon(ui::icon("chevron-down").text_color(head_fg))
                    .ghost()
                    .xsmall()
                    .dropdown_menu(move |m, window, cx| menu(m, window, cx)),
            );

        // ---- effects: a dot to switch each on or off, its name, a button to open it; + adds one
        // gives way to the meter in a short panel
        let mut fx = div()
            .id(("strip-fx", i))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .scroll_y(format!("strip-fx-{i}"))
            .border_b_1()
            .border_color(tok::border());
        let home = crate::effect_drag::Home::Strip(kind);
        let drop_at = move |before: Option<Id>| {
            move |this: &mut MixerPanel, d: &crate::effect_drag::DraggedEffect, _: &mut Window, cx: &mut Context<MixerPanel>| {
                let p = this.doc.workspace(cx);
                if let Some(cmd) = crate::effect_drag::move_cmd(&p, d, home, before) {
                    this.exec(cmd, cx);
                }
            }
        };
        let count = view.effects.len();
        // a guest's Echo cancellation: a row like an effect's, above the ones added here
        if let Some(g) = view.guest.as_ref() {
            fx = fx.child(self.guest_echo_row(i, g, cx));
        }
        for (n, (eid, name, on)) in view.effects.iter().cloned().enumerate() {
            let cmd = Command::SetStripEffectEnabled { strip: kind, effect: eid, enabled: !on };
            let open = request.clone();
            let me = cx.entity().downgrade();
            let menu = Rc::new(effect_menu(me, kind, eid, on, n, count));
            let dropdown = menu.clone();
            let dragged = crate::effect_drag::DraggedEffect { home, effect: eid, name: name.clone().into() };
            fx = fx.child(
                div()
                    .id(("fx-row", i * 64 + n))
                    // drag to reorder (or onto another strip); dropped here, it goes before this one
                    .on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
                    .drag_over::<crate::effect_drag::DraggedEffect>(|s, _, _, _| {
                        s.border_t_2().border_color(tok::accent_primary())
                    })
                    .on_drop(cx.listener(drop_at(Some(eid))))
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(24.))
                    .px_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(tok::border())
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    // a click opens it in the Inspector; a right click (or the button) is its menu
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open(crate::studio::UiRequest::OpenEffect(kind, eid), cx);
                    })
                    .context_menu(move |m, window, cx| menu(m, window, cx))
                    .child(
                        div()
                            .id(("fx-dot", i * 64 + n))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .cursor_pointer()
                            .child(div().size(px(8.)).rounded_full().bg(if on { tok::ok() } else { tok::text_tertiary() }))
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(if on { "Bypass" } else { "Turn on" }).build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.exec(cmd.clone(), cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_center()
                            .text_size(px(11.5))
                            .text_color(if on { tok::text() } else { tok::text_tertiary() })
                            .truncate()
                            .child(name),
                    )
                    .child(
                        // (its press stays here: the row's click would open the Inspector too)
                        div().flex_none().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(
                            gpui_kit::component::button::Button::new(("fx-edit", i * 64 + n))
                                .icon(ui::icon("sliders-horizontal").text_color(tok::text_secondary()))
                                .ghost()
                                .xsmall()
                                .dropdown_menu(move |m, window, cx| dropdown(m, window, cx)),
                        ),
                    ),
            );
        }
        let add = request.clone();
        fx = fx.child(
            div()
                .id(("fx-add", i))
                .drag_over::<crate::effect_drag::DraggedEffect>(|s, _, _, _| {
                    s.border_t_2().border_color(tok::accent_primary())
                })
                .on_drop(cx.listener(drop_at(None)))
                .flex()
                .flex_1()
                .min_h(px(24.))
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(tok::bg_selected()))
                .child(ui::icon("plus").size(px(14.)).text_color(tok::text_secondary()))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    add(crate::studio::UiRequest::AddEffect(kind), cx);
                }),
        );

        // ---- the stereo meter: two bars, a dB scale beside them, the peak above. The levels
        // themselves are painted by the meter overlay (MeterOverlay) where these say: they move
        // 30 times a second without the strips being laid out again.
        let spot = |what: Spot| {
            let spots = self.spots.clone();
            canvas(
                move |b, window, _| {
                    let mut spots = spots.borrow_mut();
                    let s = spots.entry(id).or_default();
                    match what {
                        Spot::Bar(c) => s.bars[c] = Some(b),
                        Spot::Readout => s.readout = Some(b),
                        Spot::Box => s.boxed = Some(b),
                    }
                    s.clip = Some(window.content_mask().bounds);
                },
                |_, _, _, _| {},
            )
            // from the element's corner (placed by itself, it would start inside the padding)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        // natively drawn meters (native_preview): the strip leaves holes for them
        let native = crate::native_preview::on() && self.doc.live();
        let bar = |c: usize| div().relative().w(px(6.)).h_full().when(!native, |d| d.bg(tok::bg_panel())).child(spot(Spot::Bar(c)));
        let mut scale = div().relative().flex_1().h_full();
        // a label every 6 dB when the meter is tall enough to read them, every 12 when it's short,
        // every 24 when it's shorter still (its height: the fader's, the levels' less their
        // padding and the readout above it)
        let step = match levels_h - 38.0 {
            h if h >= 190.0 => 6,
            h if h >= 120.0 => 12,
            _ => 24,
        };
        for db in (0..10).map(|k| -6 * k).filter(|db| db % step == 0) {
            // each label centred on its level; the top one (0) sits inside the meter's edge
            let label = div().absolute().right(px(2.));
            let label = if db == 0 { label.top(px(-1.)) } else { label.bottom(relative(meter_frac(db as f32))).mb(px(-6.)) };
            scale = scale.child(
                label
                    .text_size(px(8.5))
                    .font_family(crate::ui::MONO)
                    .whitespace_nowrap()
                    .text_color(tok::text_tertiary())
                    .child(if db == 0 { "0".to_string() } else { format!("{db}") }),
            );
        }
        let too_loud = view.guest.as_ref().is_some_and(|g| self.guest_too_loud(g));
        let peak_readout = div()
            .relative()
            .h(px(18.))
            .rounded(px(3.))
            .when(!native, |d| d.bg(tok::bg_app()))
            .child(spot(Spot::Readout))
            // a guest whose sound clips before it reaches here: said where the peak is
            .when(too_loud, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .bg(tok::bg_app())
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::warn())
                        .child("Too loud"),
                )
            });
        let readout = |text: String| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(px(18.))
                .rounded(px(3.))
                .text_size(px(10.))
                .font_family(crate::ui::MONO)
                .child(text)
        };
        let meter = div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(44.))
            .h_full()
            .child(peak_readout)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .p(px(3.))
                    .rounded(px(3.))
                    .when(!native, |d| d.bg(tok::bg_app()))
                    .child(spot(Spot::Box))
                    .child(bar(0))
                    .child(bar(1))
                    .child(scale),
            );

        // ---- the fader: its value above, a long throw, a thumb you can grab
        let faders = self.faders.clone();
        let fader = div()
            .id(("fader", i))
            .relative()
            .flex_1()
            .min_h_0()
            .w(px(24.))
            .cursor_pointer()
            .child(
                canvas(
                    move |b, _, _| {
                        faders.borrow_mut().insert(id, b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(div().absolute().left(px(10.)).top(px(4.)).bottom(px(4.)).w(px(4.)).rounded_full().bg(tok::bg_app()))
            // unity
            .child(div().absolute().left(px(4.)).w(px(16.)).h(px(1.)).top(relative(1.0 - db_to_pos(0.0))).bg(tok::text_tertiary()))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(relative(1.0 - db_to_pos(volume)))
                    .mt(px(-8.))
                    .w(px(24.))
                    .h(px(16.))
                    .rounded(px(3.))
                    .bg(tok::text_secondary())
                    .border_1()
                    .border_color(tok::text())
                    .shadow_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(12.)).h(px(2.)).rounded_full().bg(tok::bg_app())),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        if let Some(cmd) = unity.clone() {
                            this.exec(cmd, cx);
                        }
                        return;
                    }
                    this.doc.begin_gesture(cx);
                    this.dragging = Some(id);
                    this.fader_to(id, ev.position.y, cx);
                }),
            );
        let fader_col = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .h_full()
            .child(readout(if volume.is_finite() { format!("{volume:.1}") } else { "-inf".into() }).w(px(34.)).text_color(tok::text()))
            .child(fader);

        // ---- the buttons
        // a symbol: an icon's name, or a letter
        let button = |key: &'static str, symbol: &'static str, tip: &'static str, on: bool, on_bg: Hsla, w: f32| {
            // its colour follows its state over 120 ms
            let eased = ui::motion::remembered(&(key, i).into(), if on { 1.0 } else { 0.0 }, Instant::now());
            let (k, moving) = (eased.value(Instant::now()), eased.moving(Instant::now()));
            let fg = ui::motion::mix_color(tok::text_secondary(), tok::text_inverse(), k);
            let fill = ui::motion::mix_color(tok::bg_app(), on_bg, k);
            div()
                .id((key, i))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .w(px(w))
                .h(px(26.))
                .rounded(px(5.))
                .border_1()
                .border_color(ui::motion::mix_color(tok::border_strong(), on_bg, k))
                .bg(fill)
                .cursor_pointer()
                .hover(|d| d.opacity(0.85))
                .text_size(px(12.))
                .font_weight(FontWeight::BOLD)
                .text_color(fg)
                .map(|d| match symbol.len() {
                    1 => d.child(symbol),
                    _ => d.child(ui::icon(symbol).size(px(14.)).text_color(fg)),
                })
                .child(div().absolute().child(ui::motion::ticking(moving)))
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
        };
        let pan_text = |pan: f32| {
            if pan.abs() < 0.005 {
                "C".to_string()
            } else if pan < 0.0 {
                format!("L{:.0}", -pan * 100.0)
            } else {
                format!("R{:.0}", pan * 100.0)
            }
        };
        // pan, trim, Cue and Mute, at the foot beside the fader: in a column, or (a short panel)
        // two by two, the knobs above Cue and Mute. Each is placed from the corner, so on the way
        // from one to the other they slide to their new places.
        let t = knobs;
        const CELL: f32 = 28.0;
        const BUTTON_H: f32 = 26.0;
        const GAP: f32 = 6.0;
        let knob_h = self.rotary_h.get();
        let pan_knob = view.pan.map(|pan| self.rotary(i * 4, Knob::Pan(id), pan, "PAN", pan_text(pan), CELL, cx));
        let trim_knob = view.trim.map(|t| self.rotary(i * 4 + 1, Knob::Trim(id), t, "TRIM", format!("{t:+.1}"), CELL, cx));
        let cue_button = cue.map(|cue| {
            let tip = if cue { "Stop listening in headphones" } else { "Listen in headphones" };
            button("cue", "headphones", tip, cue, tok::warn(), CELL).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let p = this.doc.workspace(cx);
                if let Some(cmd) = cue_cmd(&p, kind, !cue) {
                    this.exec(cmd, cx);
                }
            }))
        });
        let mute_button = button("mute", "M", if muted { "Unmute" } else { "Mute" }, muted, tok::live(), CELL).on_click(
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if let Some(cmd) = mute.clone() {
                    this.exec(cmd, cx);
                }
            }),
        );
        // S: the Editor's solo (amber, as a strip in headphones is in Live), where Live has Cue
        let solo_button = view.solo.map(|solo| {
            let tip = if solo { "Stop soloing" } else { "Hear only this track (and other soloed ones) while playing; exports never solo" };
            button("solo", "S", tip, solo, tok::warn(), CELL).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let p = this.doc.workspace(cx);
                if let Some(t) = p.track(id) {
                    this.exec(Command::UpdateTrack { track: Track { solo: !solo, ..(**t).clone() } }, cx);
                }
            }))
        });
        let cue_button = cue_button.or(solo_button);
        // a guest's Talk (held: the host talks to them alone)
        let talk_button = view.guest.as_ref().map(|g| self.guest_talk(i, g, CELL, cx));
        // (right, bottom) of each: in the column (t = 1) and two by two (t = 0)
        let lerp = |a: (f32, f32), b: (f32, f32)| (b.0 + (a.0 - b.0) * t, b.1 + (a.1 - b.1) * t);
        // top to bottom in the column: Cue, M; two by two: Cue beside M, the knobs above them
        // (a guest's Talk: beside M in the column, above it two by two, the knobs a row higher)
        let rows = |n: f32| n * (BUTTON_H + GAP);
        let column_n = 1.0 + cue_button.is_some() as u8 as f32;
        let grid_n = 1.0 + talk_button.is_some() as u8 as f32;
        let talk_at = lerp((CELL + 4.0, 0.0), (0.0, rows(1.0)));
        let buttons_h = rows(column_n);
        let mute_at = (0.0, 0.0);
        let cue_at = lerp((0.0, rows(1.0)), (CELL + 4.0, 0.0));
        let (trim_col, trim_grid) = ((0.0, buttons_h), (if pan_knob.is_some() { 0.0 } else { CELL + 4.0 }, rows(grid_n)));
        let trim_at = lerp(trim_col, trim_grid);
        let pan_col = (0.0, buttons_h + if trim_knob.is_some() { knob_h + GAP } else { 0.0 });
        let pan_at = lerp(pan_col, (CELL + 4.0, rows(grid_n)));
        let place = |el: AnyElement, (right, bottom): (f32, f32)| {
            div().absolute().right(px(right)).bottom(px(bottom)).w(px(CELL)).flex().justify_center().child(el)
        };
        // a knob's height (label, dial, value), measured as it's drawn: where the column stacks them
        let measure = {
            let (rotary_h, me) = (self.rotary_h.clone(), cx.entity().downgrade());
            canvas(
                move |b, _, cx| {
                    let h = f32::from(b.size.height);
                    if (h - rotary_h.get()).abs() > 0.5 {
                        rotary_h.set(h);
                        redraw(me.clone(), cx);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        // (measured on the first knob)
        let mut measure = Some(measure);
        let mut measured = |k: Div| div().relative().child(k).children(measure.take()).into_any_element();
        let pan_el = pan_knob.map(|k| place(measured(k), pan_at));
        let trim_el = trim_knob.map(|k| place(measured(k), trim_at));
        let buttons = div()
            .relative()
            .flex_none()
            .w(px(2.0 * CELL + 4.0))
            .h_full()
            .overflow_hidden()
            .children(pan_el)
            .children(trim_el)
            .children(cue_button.map(|b| place(b.into_any_element(), cue_at)))
            .children(talk_button.map(|b| place(b.into_any_element(), talk_at)))
            .child(place(mute_button.into_any_element(), mute_at));

        let levels = div()
            .flex()
            .flex_1()
            .justify_between()
            .min_h(px(levels_min))
            .px_2()
            .py_2()
            .child(div().flex().gap_1().h_full().child(meter).child(fader_col))
            .child(buttons);

        div()
            .id(("strip", i))
            .flex()
            .flex_col()
            .flex_none()
            .w(px(STRIP_W))
            .h_full()
            .min_h(px(
                30. + settled_h + levels_min + FOOT_H,
            ))
            .rounded(px(8.))
            .overflow_hidden()
            .when(!native, |d| d.bg(tok::bg_raised()))
            .when(native, |d| {
                let spots = self.spots.clone();
                d.child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| {
                            let holes: Vec<Bounds<Pixels>> = spots.borrow().get(&id).map(|s| s.holes().collect()).unwrap_or_default();
                            paint_except(window, b, &holes, tok::bg_raised(), px(8.));
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .border_1()
            .border_color(if selected {
                tok::accent_primary()
            } else if view.cue == Some(true) || view.solo == Some(true) {
                // in headphones: outlined amber, as its Cue button is
                tok::warn()
            } else {
                tok::border()
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.doc.select_track(Some(id), cx)
            }))
            .child(header)
            // effects and routing: the same height on every strip
            // (each clipped to the height it has so far, and faded as much)
            // (the Editor's master has no effects)
            .when(reveal.fx > 0.0 && (self.doc.live() || kind != MixerStrip::Master), |d| {
                // (a guest's Echo cancellation and Hears above their effects)
                d.child(div().flex().flex_col().flex_shrink(1.0).min_h_0().h(px(fx_h)).overflow_hidden().child(fx))
            })
            .when(reveal.routing > 0.0, |d| {
                // drawn whenever it's on its way in, so its height is known (none hidden till then)
                let me = cx.entity().downgrade();
                let section = match (view.channel.as_ref(), view.mix_to_program) {
                    (Some(ch), _) => Some(self.measured(id, self.channel(i, view, ch, &workspace, cx), me)),
                    (None, Some(on)) => Some(self.measured(id, self.mix_output(i, id, on, &workspace, cx), me)),
                    (None, None) => None,
                };
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink(1.0)
                        .min_h_0()
                        .h(px(routing_h))
                        .overflow_hidden()
                        .children(section),
                )
            })
            .child(levels)
            // the source, full width, centred in its row: always shown in Live (the Editor's
            // tracks play their clips)
            .when(self.doc.live(), |d| {
                d.child(
                    div().flex().flex_col().flex_none().justify_center().h(px(FOOT_H)).px_2().pb_1().child(match &view.guest {
                        Some(g) => self.guest_foot(i, g, cx),
                        None => self.strip_source(i, view, cx),
                    }),
                )
            })
    }

    /// The strip's foot: a track's device (pick another here), or what the strip is.
    fn strip_source(&self, i: usize, view: &StripView, cx: &mut Context<Self>) -> AnyElement {
        let chip = |icon: &'static str, label: String| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(tok::border_strong())
                .text_size(px(11.5))
                .text_color(tok::text_secondary())
                .child(ui::icon(icon).size(px(13.)).flex_none())
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        match &view.source {
            Some(src) => {
                let (track, current) = (view.id, src.current.clone());
                let me = cx.entity().downgrade();
                gpui_kit::component::button::Button::new(("strip-source", i))
                    .icon(ui::icon(src.icon))
                    .label(src.label.clone())
                    .small()
                    .outline()
                    .w_full()
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, window, cx| {
                        use gpui_kit::component::menu::PopupMenuItem;
                        let pick = move |to: TrackSource, app: String, label: String, me: WeakEntity<MixerPanel>, on: bool| {
                            source_item(track, to, app, label, me, on)
                        };
                        let mut menu = menu.item(PopupMenuItem::label("Microphones and interfaces"));
                        let mut devices = vec![(String::new(), SYSTEM_DEFAULT.to_string())];
                        devices.extend(lightair_host::devices::input_devices().into_iter().map(|d| {
                            let n = if d.channels == 1 { "1 input".to_string() } else { format!("{} inputs", d.channels) };
                            (d.id.clone(), format!("{} · {n}", d.name))
                        }));
                        for (value, label) in devices {
                            let to = TrackSource::Device(value);
                            let on = to == current;
                            menu = menu.item(pick(to, String::new(), label, me.clone(), on));
                        }
                        menu = menu.separator().item(pick(
                            TrackSource::Desktop(String::new()),
                            String::new(),
                            "Desktop audio".into(),
                            me.clone(),
                            current == TrackSource::Desktop(String::new()),
                        ));
                        // Windows: what one output plays (headphones, a second screen's speakers)
                        if cfg!(windows) {
                            for d in lightair_host::devices::output_devices() {
                                let to = TrackSource::Desktop(d.id.clone());
                                let on = to == current;
                                menu = menu.item(pick(to, String::new(), format!("Desktop audio · {}", d.name), me.clone(), on));
                            }
                        }
                        let (me2, current2) = (me.clone(), current.clone());
                        menu.submenu("App", window, cx, move |mut sub, _, _| {
                            let apps = running_apps();
                            if apps.is_empty() {
                                sub = sub.item(PopupMenuItem::new("No apps open").disabled(true));
                            }
                            for (name, bundle) in apps {
                                let to = TrackSource::App(bundle);
                                let on = to == current2;
                                sub = sub.item(source_item(track, to, name.clone(), name, me2.clone(), on));
                            }
                            sub
                        })
                    })
                    .into_any_element()
            }
            None => chip(
                match view.kind {
                    MixerStrip::Bus(_) => "group",
                    MixerStrip::Mix(_) => "split",
                    _ => "radio",
                },
                match view.kind {
                    MixerStrip::Bus(_) => "Bus".into(),
                    MixerStrip::Mix(_) => "Mix".into(),
                    _ => "Stream & recording".into(),
                },
            )
            .into_any_element(),
        }
    }
}

/// Lays the mixer out again once this frame is drawn (a measurement it's laid out by changed).
fn redraw(me: WeakEntity<MixerPanel>, cx: &mut App) {
    cx.defer(move |cx| {
        me.update(cx, |_, cx| cx.notify()).ok();
    });
}

/// Stream loudness (EBU R128): short-term and integrated, against the common −14 LUFS target.
/// Click to start integrated loudness over.
fn loudness_readout<T: 'static>(cx: &mut Context<T>) -> Option<impl IntoElement> {
    let r = stream_loudness()?;
    let show = |v: f64| if v.is_finite() { format!("{v:.1}") } else { "—".into() };
    // Against the loudness target (Settings › Audio): within 2 LU is on target; well below
    // sounds quiet; above gets turned down by the platform.
    let target = crate::prefs::LOUDNESS_TARGET.load(std::sync::atomic::Ordering::Relaxed) as f64;
    let colour = match r.short_term {
        v if !v.is_finite() || v < target - 10.0 => tok::text_tertiary(),
        v if v > target + 4.0 => tok::warn(),
        v if (v - target).abs() <= 2.0 => tok::ok(),
        _ => tok::text_secondary(),
    };
    Some(
        div()
            .id("loudness")
            .flex()
            .items_baseline()
            .gap_2()
            .px_2()
            .py_0p5()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|d| d.bg(tok::bg_raised()))
            .font_family(crate::ui::MONO)
            .text_size(px(11.))
            .child(div().text_color(tok::text_tertiary()).child("LUFS"))
            .child(div().text_color(colour).child(format!("S {}", show(r.short_term))))
            .child(div().text_color(tok::text_secondary()).child(format!("I {}", show(r.integrated))))
            .tooltip(|w, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Stream loudness: short-term (3 s) and integrated, green on your target (Settings › Audio). Click to reset integrated.",
                )
                .build(w, cx)
            })
            .on_click(cx.listener(|_, _, _, cx| {
                lightair_host::loudness::reset_stream_loudness();
                LOUDNESS.lock().1 = None;
                cx.notify();
            })),
    )
}

/// The stream's loudness as last read, and when.
static LOUDNESS: parking_lot::Mutex<(Option<lightair_host::loudness::LoudnessReading>, Option<Instant>)> =
    parking_lot::Mutex::new((None, None));

/// The stream's loudness, read again at most a few times a second: the dock's title is drawn
/// with every frame the mixer's meters draw, and a reading goes through every 400 ms block since
/// the last reset with the audio thread's meter locked.
fn stream_loudness() -> Option<lightair_host::loudness::LoudnessReading> {
    let mut last = LOUDNESS.lock();
    if last.1.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(250)) {
        *last = (lightair_host::loudness::stream_loudness(), Some(Instant::now()));
    }
    last.0
}

// ---------------------------------------------------------------- dock panel
/// Where a strip's meter is: its two bars, the peak readout above them, and the area that clips
/// them (the strips scroll), in window pixels, as the strip was last laid out.
#[derive(Clone, Copy, Default)]
pub(crate) struct MeterSpot {
    bars: [Option<Bounds<Pixels>>; 2],
    readout: Option<Bounds<Pixels>>,
    clip: Option<Bounds<Pixels>>,
    /// The box the bars are in (drawn natively: native_preview).
    boxed: Option<Bounds<Pixels>>,
}

impl MeterSpot {
    /// Where the native meter goes, once all of it is laid out.
    fn place(&self) -> Option<crate::native_preview::MeterPlace> {
        Some(crate::native_preview::MeterPlace {
            boxed: self.boxed?,
            bars: [self.bars[0]?, self.bars[1]?],
            readout: self.readout?,
            clip: self.clip?,
        })
    }

    /// The holes the strip leaves for it (the box and the readout).
    fn holes(&self) -> impl Iterator<Item = Bounds<Pixels>> {
        self.boxed.into_iter().chain(self.readout)
    }
}

/// Paints `bounds` (corners rounded `radius`) in `colour` except where `holes` are: where a
/// native meter under the window shows through (native_preview).
fn paint_except(window: &mut Window, bounds: Bounds<Pixels>, holes: &[Bounds<Pixels>], colour: Hsla, radius: Pixels) {
    let holes: Vec<Bounds<Pixels>> = holes.iter().filter_map(|h| h.intersect(&bounds).filter_empty()).collect();
    if holes.is_empty() {
        window.paint_quad(fill(bounds, colour).corner_radii(radius));
        return;
    }
    // bands between the holes' top and bottom edges; in each, what the holes leave of the width
    let mut ys = vec![bounds.top(), bounds.bottom()];
    for h in &holes {
        ys.push(h.top());
        ys.push(h.bottom());
    }
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    ys.dedup();
    for w in ys.windows(2) {
        let (y0, y1) = (w[0], w[1]);
        if y1 <= y0 {
            continue;
        }
        let mut xs: Vec<(Pixels, Pixels)> = holes
            .iter()
            .filter(|h| h.top() < y1 && h.bottom() > y0)
            .map(|h| (h.left(), h.right()))
            .collect();
        xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut x = bounds.left();
        let mut pieces = vec![];
        for (l, r) in xs {
            if l > x {
                pieces.push((x, l));
            }
            x = x.max(r);
        }
        if x < bounds.right() {
            pieces.push((x, bounds.right()));
        }
        for (l, r) in pieces {
            let piece = Bounds::from_corners(point(l, y0), point(r, y1));
            // the outer corners stay round
            let top = y0 == bounds.top();
            let bottom = y1 == bounds.bottom();
            let corners = Corners {
                top_left: if top && l == bounds.left() { radius } else { px(0.) },
                top_right: if top && r == bounds.right() { radius } else { px(0.) },
                bottom_left: if bottom && l == bounds.left() { radius } else { px(0.) },
                bottom_right: if bottom && r == bounds.right() { radius } else { px(0.) },
            };
            window.paint_quad(fill(piece, colour).corner_radii(corners));
        }
    }
}

trait FilterEmpty: Sized {
    fn filter_empty(self) -> Option<Self>;
}

impl FilterEmpty for Bounds<Pixels> {
    fn filter_empty(self) -> Option<Self> {
        (self.size.width > px(0.) && self.size.height > px(0.)).then_some(self)
    }
}

pub(crate) type Spots = Rc<RefCell<HashMap<Id, MeterSpot>>>;

#[derive(Clone, Copy)]
enum Spot {
    Bar(usize),
    Readout,
    Box,
}

/// How often the meters move (ms): 30 times a second, always (they must stay fluid).
fn meter_ms() -> u64 {
    33
}

/// Peak hold (the marker every console leaves at the recent peak): held this long, then it
/// falls this fast.
const HOLD_S: f32 = 1.5;
const HOLD_FALL_DB_S: f32 = 12.0;
/// The peak readout: the held peak, changing at most this often (a number that moved every
/// frame couldn't be read).
const READOUT_S: f32 = 0.25;

/// One strip's meter as displayed: the bars (rise at once, fall at 24 dB/s), each channel's
/// peak hold and when it was set, and the readout's number and when it last changed.
#[derive(Clone, Copy)]
struct Shown {
    bars: [f32; 2],
    hold: [(f32, Instant); 2],
    readout: (f32, Instant),
}

/// The meters' levels, painted over the mixer where its strips left room for them. Only this
/// redraws 30 times a second; the strips (cached) are laid out again only when they change. In
/// GPUI a view that redraws takes its parents with it, but not their other children.
pub struct MeterOverlay {
    spots: Spots,
    /// Each strip's meter as displayed.
    display: HashMap<Id, Shown>,
    last_frame: Instant,
    /// When the meters last moved.
    moved: Instant,
    /// The last frame drew every meter silent (empty bars, no hold, "-inf"): drawn again only
    /// once a level comes.
    silent: bool,
    /// The strips that frame drew (a strip laid out since, or added, isn't silent until drawn).
    painted: Vec<Id>,
}

impl MeterOverlay {
    /// The meters GPUI draws for `panel` (the Editor's mixer: never natively).
    pub fn of(panel: &Entity<MixerPanel>, cx: &mut App) -> Entity<MeterOverlay> {
        let spots = panel.read(cx).spots.clone();
        cx.new(|cx| MeterOverlay::new(spots, cx))
    }

    fn new(spots: Spots, cx: &mut Context<Self>) -> Self {
        // about 30 times a second, in step with the canvas's frames when it shows a live picture
        // (`tick`: one window redraw for both); on its own when it doesn't
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(33)).await;
                let alive = this.update(cx, |m, cx| {
                    if m.moved.elapsed() >= std::time::Duration::from_millis(meter_ms() + 17) && !m.still() {
                        m.moved = Instant::now();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { spots, display: HashMap::new(), last_frame: Instant::now(), moved: Instant::now(), silent: false, painted: Vec::new() }
    }

    /// Nothing would move: the meters were drawn silent and every level still is.
    fn still(&self) -> bool {
        let spots = self.spots.borrow();
        self.silent
            && spots.len() == self.painted.len()
            && spots.keys().all(|id| self.painted.contains(id))
            && spots.keys().all(|id| {
                meters().get(*id).is_none_or(|c| c.levels().peak.iter().all(|p| is_quiet(*p)))
            })
    }

    /// The canvas drew a frame: the meters move with it if they're due (same redraw).
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.moved.elapsed() >= std::time::Duration::from_millis(meter_ms() - 3) && !self.still() {
            self.moved = Instant::now();
            cx.notify();
        }
    }
}

impl Render for MeterOverlay {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let ids: Vec<Id> = self.spots.borrow().keys().copied().collect();
        self.display.retain(|id, _| ids.contains(id));
        self.painted = ids.clone();
        let mut paint = Vec::with_capacity(ids.len());
        for id in ids {
            let levels = meters().get(id).map(|c| c.levels());
            let quiet = f32::NEG_INFINITY;
            let shown = self.display.entry(id).or_insert(Shown { bars: [quiet; 2], hold: [(quiet, now); 2], readout: (quiet, now) });
            for c in 0..2 {
                let target = levels.map_or(quiet, |l| l.peak[c]);
                // the bar: rises at once, falls at 24 dB/s
                let value = &mut shown.bars[c];
                let fallen = if value.is_finite() { *value - 24.0 * dt } else { quiet };
                *value = if target > fallen { target } else { fallen.max(-90.0) };
                // the hold: set by a new peak, kept a while, then falling slowly, never below the bar
                let (level, since) = &mut shown.hold[c];
                if target >= *level {
                    (*level, *since) = (target, now);
                } else if now.duration_since(*since).as_secs_f32() > HOLD_S {
                    *level = (*level - HOLD_FALL_DB_S * dt).max(shown.bars[c]);
                    if *level <= -90.0 {
                        *level = quiet;
                    }
                }
            }
            // the readout: the held peak, a few times a second
            let held = shown.hold[0].0.max(shown.hold[1].0);
            if now.duration_since(shown.readout.1).as_secs_f32() >= READOUT_S || held > shown.readout.0 {
                shown.readout = (held, now);
            }
            paint.push((id, *shown));
        }
        self.silent = paint.iter().all(|(_, s)| {
            s.bars.iter().all(|v| is_quiet(*v)) && s.hold.iter().all(|h| is_quiet(h.0)) && is_quiet(s.readout.0)
        });
        // where each meter is, read as this frame paints: the strips were laid out just before
        // (read at render, a strip laid out again would leave the levels where it was a frame ago)
        let at = self.spots.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                // green below −20, yellow −20…−9, red above −9 dBFS
                let (g_end, y_end) = (meter_frac(-20.0), meter_frac(-9.0));
                let at = at.borrow();
                for (id, shown) in &paint {
                    let Some(spot) = at.get(id) else { continue };
                    let clip = spot.clip.map(|bounds| ContentMask { bounds });
                    window.with_content_mask(clip, |window| {
                        let colour_at = |frac: f32| if frac > y_end { tok::error() } else if frac > g_end { tok::warn() } else { tok::ok() };
                        for (c, b) in spot.bars.iter().enumerate() {
                            let Some(b) = b else { continue };
                            // the peak hold: a 2-pixel line where the recent peak was
                            let held = shown.hold[c].0;
                            if held > -90.0 {
                                let f = meter_frac(held);
                                let y = b.origin.y + b.size.height * (1.0 - f);
                                window.paint_quad(fill(Bounds::from_corners(point(b.origin.x, y), point(b.origin.x + b.size.width, (y + px(2.)).min(b.origin.y + b.size.height))), colour_at(f)));
                            }
                            let frac = meter_frac(shown.bars[c]);
                            for (from, to, colour) in [(0.0, g_end, tok::ok()), (g_end, y_end, tok::warn()), (y_end, 1.0, tok::error())] {
                                let top = frac.min(to);
                                if top <= from {
                                    continue;
                                }
                                let h = b.size.height;
                                let y0 = b.origin.y + h * (1.0 - top);
                                let y1 = b.origin.y + h * (1.0 - from);
                                window.paint_quad(fill(Bounds::from_corners(point(b.origin.x, y0), point(b.origin.x + b.size.width, y1)), colour));
                            }
                        }
                        if let Some(b) = spot.readout {
                            let peak = shown.readout.0;
                            let text: SharedString = if peak > -90.0 { format!("{peak:.1}").into() } else { "-inf".into() };
                            let colour = if peak > -1.0 { tok::error() } else { tok::text_secondary() };
                            let run = TextRun { len: text.len(), font: font(crate::ui::MONO), color: colour, background_color: None, underline: None, strikethrough: None };
                            let size = px(10.);
                            let line = window.text_system().shape_line(text, size, &[run], None);
                            let line_h = px(12.);
                            let origin = point(b.origin.x, b.origin.y + (b.size.height - line_h) / 2.0);
                            let _ = line.paint(origin, line_h, TextAlign::Center, Some(b.size.width), window, cx);
                        }
                    });
                }
            },
        )
        .size_full()
    }
}

/// The mixer as a dock panel: its strips (cached: redrawn only when they change) and the meter
/// overlay above them.
pub struct MixerDock {
    body: Entity<MixerPanel>,
    /// GPUI's meters (where they aren't drawn natively).
    overlay: Option<Entity<MeterOverlay>>,
}

impl MixerDock {
    pub fn new(body: Entity<MixerPanel>, cx: &mut Context<Self>) -> Self {
        let spots = body.read(cx).spots.clone();
        let overlay = (!crate::native_preview::on()).then(|| cx.new(|cx| MeterOverlay::new(spots, cx)));
        Self { body, overlay }
    }

    /// In a window of its own (shell/panel_window), or back in the dock: the natively drawn
    /// meters are the main window's, so in another window GPUI draws them.
    pub fn set_own_window(&mut self, own: bool, cx: &mut Context<Self>) {
        let native = crate::native_preview::on();
        if let Some(n) = self.body.read(cx).native.borrow_mut().as_mut() {
            n.show_meters(!own);
        }
        if own && self.overlay.is_none() {
            let spots = self.body.read(cx).spots.clone();
            self.overlay = Some(cx.new(|cx| MeterOverlay::new(spots, cx)));
        } else if !own && native {
            self.overlay = None;
        }
        cx.notify();
    }

    /// The canvas drew a frame: the meters move with it if they're due.
    pub fn tick_meters(this: &Entity<Self>, cx: &mut App) {
        if let Some(overlay) = this.read(cx).overlay.clone() {
            overlay.update(cx, |m, cx| m.tick(cx));
        }
    }
}

impl Render for MixerDock {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(self.body.clone().cached(StyleRefinement::default().size_full()))
            .children(self.overlay.clone().map(|o| div().absolute().inset_0().child(o)))
    }
}

impl gpui_kit::component::dock::BasePanel for MixerDock {
    fn panel_name(&self) -> &'static str {
        "mixer"
    }

    /// The natively drawn meters show with the mixer's tab.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        let native = self.body.read(cx).native.clone();
        if let Some(n) = native.borrow_mut().as_mut() {
            n.show_meters(active);
        }
    }
}

impl gpui_kit::component::dock::Panel for MixerDock {
    /// None: the tab shows `title` (icon and name).
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::panel_title("audio-lines", "Audio Mixer")
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn toolbar_buttons(
        &mut self,
        _: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Vec<gpui_kit::component::button::Button>> {
        use gpui_kit::component::Sizable;
        use gpui_kit::component::button::ButtonVariants;
        let body = self.body.clone();
        Some(vec![
            gpui_kit::component::button::Button::new("mixer-add")
                .icon(ui::icon("plus"))
                .ghost()
                .xsmall()
                .tooltip("Add a track, bus or mix")
                .on_click(move |_, window, cx| body.update(cx, |m, cx| m.toggle_add_track(window, cx))),
        ])
    }

    fn title_suffix(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        Some(div().flex().items_center().gap_1().children(loudness_readout(cx)))
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    /// Not cached as a whole: the meter overlay moves 30 times a second and would take the
    /// strips with it; the strips are cached on their own.
    fn cached(&self, _: &App) -> bool {
        false
    }

    /// Meters drawn under the window (native_preview) show through the mixer's holes.
    fn transparent(&self, _: &App) -> bool {
        crate::native_preview::on()
    }
}

impl EventEmitter<gpui_kit::component::dock::PanelEvent> for MixerDock {}

impl Focusable for MixerDock {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.body.read(cx).focus.clone()
    }
}

/// What a strip's menu offers (its commands, worked out from the workspace).
#[derive(Clone)]
struct StripMenu {
    muted: bool,
    mute: Option<Command>,
    cue: Option<(bool, Command)>,
    reset: Option<Command>,
    remove: Option<(&'static str, Command)>,
    /// The strip to rename (Program keeps its name).
    rename: Option<MixerStrip>,
    /// A guest's strip: their key and first name (its menu: Rename, Colour, Remove them).
    guest: Option<(String, String)>,
    strip: MixerStrip,
    color: Option<u32>,
}

impl StripMenu {
    fn of(p: &Workspace, v: &StripView) -> Self {
        Self {
            muted: v.muted,
            mute: mute_cmd(p, v.kind, !v.muted),
            cue: v.cue.and_then(|c| Some((c, cue_cmd(p, v.kind, !c)?))),
            reset: (v.volume_db.abs() >= 0.05).then(|| volume_cmd(p, v.kind, 0.0)).flatten(),
            remove: match v.kind {
                MixerStrip::Track(track) => Some(("Remove track", Command::RemoveTrack { track })),
                MixerStrip::Bus(bus) => Some(("Remove bus", Command::RemoveBus { bus })),
                MixerStrip::Mix(mix) => Some(("Remove mix", Command::RemoveMix { mix })),
                MixerStrip::Master => None,
            },
            rename: (v.kind != MixerStrip::Master).then_some(v.kind),
            guest: v.guest.as_ref().map(|g| (g.id.to_string(), g.name.split_whitespace().next().unwrap_or(&g.name).to_string())),
            strip: v.kind,
            color: v.color,
        }
    }
}

/// A strip's menu (its ⌄ and right-click): mute, listen, back to 0 dB, remove.
/// What an effect's menu on a strip does.
#[derive(Clone, Copy)]
enum FxAction {
    Open,
    Toggle,
    Move(i32),
    Duplicate,
    Remove,
}

impl MixerPanel {
    fn effect_action(&mut self, strip: MixerStrip, effect: Id, action: FxAction, cx: &mut Context<Self>) {
        let p = self.doc.workspace(cx);
        let home = crate::effect_drag::Home::Strip(strip);
        let Some(effects) = home.effects(&p) else { return };
        let Some(at) = effects.iter().position(|e| e.id == effect) else { return };
        let fx = effects[at].clone();
        let cmd = match action {
            FxAction::Open => {
                self.doc.request(crate::studio::UiRequest::OpenEffect(strip, effect), cx);
                return;
            }
            FxAction::Toggle => Command::SetStripEffectEnabled { strip, effect, enabled: !fx.enabled },
            FxAction::Move(by) => {
                let to = at as i32 + by;
                if to < 0 || to as usize >= effects.len() {
                    return;
                }
                let label = format!("Move {}", fx.name);
                Command::Batch {
                    label,
                    commands: vec![
                        Command::RemoveStripEffect { strip, effect },
                        Command::AddStripEffect { strip, effect: fx, index: Some(to as usize) },
                    ],
                }
            }
            FxAction::Duplicate => {
                let mut copy = fx;
                copy.id = Id::new();
                Command::AddStripEffect { strip, effect: copy, index: Some(at + 1) }
            }
            FxAction::Remove => Command::RemoveStripEffect { strip, effect },
        };
        self.exec(cmd, cx);
    }
}

/// An effect's menu on a strip (its right click and its button): open it in the Inspector,
/// switch it, move, duplicate or remove it.
fn effect_menu(
    me: WeakEntity<MixerPanel>,
    strip: MixerStrip,
    effect: Id,
    on: bool,
    at: usize,
    count: usize,
) -> impl Fn(
    gpui_kit::component::menu::PopupMenu,
    &mut Window,
    &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu
+ 'static {
    use gpui_kit::component::menu::PopupMenuItem;
    move |mut menu, _, _| {
        let run = |action: FxAction| {
            let me = me.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                if let Some(me) = me.upgrade() {
                    me.update(cx, |this, cx| this.effect_action(strip, effect, action, cx));
                }
            }
        };
        menu = menu
            .item(PopupMenuItem::new("Open in Inspector").icon(crate::ui::icon("sliders-horizontal")).on_click(run(FxAction::Open)))
            .item(
                PopupMenuItem::new(if on { "Bypass" } else { "Turn on" })
                    .icon(crate::ui::icon("power"))
                    .on_click(run(FxAction::Toggle)),
            )
            .separator();
        if at > 0 {
            menu = menu.item(PopupMenuItem::new("Move up").icon(crate::ui::icon("chevron-up")).on_click(run(FxAction::Move(-1))));
        }
        if at + 1 < count {
            menu =
                menu.item(PopupMenuItem::new("Move down").icon(crate::ui::icon("chevron-down")).on_click(run(FxAction::Move(1))));
        }
        menu.item(PopupMenuItem::new("Duplicate").icon(crate::ui::icon("copy-plus")).on_click(run(FxAction::Duplicate)))
            .separator()
            .item(PopupMenuItem::new("Remove").icon(crate::ui::icon("trash")).on_click(run(FxAction::Remove)))
    }
}

fn strip_menu(
    studio: WeakMixerDoc,
    me: WeakEntity<MixerPanel>,
    m: StripMenu,
) -> impl Fn(
    gpui_kit::component::menu::PopupMenu,
    &mut Window,
    &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu
+ 'static {
    use gpui_kit::component::menu::PopupMenuItem;
    move |mut menu, window, cx| {
        let run = |cmd: Command| {
            let studio = studio.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                if let Some(s) = studio.upgrade() {
                    s.execute(cmd.clone(), cx);
                }
            }
        };
        if let Some(cmd) = m.mute.clone().filter(|_| m.guest.is_none()) {
            menu = menu.item(
                PopupMenuItem::new(if m.muted { "Unmute" } else { "Mute" })
                    .icon(crate::ui::icon(if m.muted { "volume-2" } else { "volume-x" }))
                    .on_click(run(cmd)),
            );
        }
        if let Some((on, cmd)) = m.cue.clone().filter(|_| m.guest.is_none()) {
            menu = menu.item(
                PopupMenuItem::new("Listen in headphones").icon(crate::ui::icon("headphones")).checked(on).on_click(run(cmd)),
            );
        }
        if let Some(strip) = m.rename {
            let me = me.clone();
            menu = menu.item(PopupMenuItem::new("Rename…").icon(crate::ui::icon("pencil")).on_click(
                move |_, window, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| this.start_rename(strip, window, cx));
                    }
                },
            ));
        }
        // the header's colour (the Editor's: its track's, shown on the timeline too)
        {
            let (studio, strip, current) = (studio.clone(), m.strip, m.color);
            menu = menu.submenu_with_icon(Some(crate::ui::icon("palette")), "Colour", window, cx, move |mut sub, _, _| {
                let set = |color: Option<u32>| {
                    let studio = studio.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        if let Some(s) = studio.upgrade() {
                            s.execute(Command::SetStripColor { strip, color }, cx);
                        }
                    }
                };
                sub = sub.item(PopupMenuItem::new("None").checked(current.is_none()).on_click(set(None)));
                for &(name, c) in STRIP_COLOURS {
                    sub = sub.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().size(px(11.)).rounded_full().bg(strip_colour(c)))
                                .child(name)
                        })
                        .checked(current == Some(c))
                        .on_click(set(Some(c))),
                    );
                }
                sub
            });
        }
        // a guest's: Rename, Colour, and Remove them (out of the call, as their Inspector does)
        if let Some((key, first)) = m.guest.clone() {
            return menu.separator().item(PopupMenuItem::new(format!("Remove {first}")).icon(crate::ui::icon("user-x")).on_click(
                move |_, _, _| lightair_host::guests::service().remove(&key),
            ));
        }
        menu = match m.reset.clone() {
            Some(cmd) => menu.item(PopupMenuItem::new("Reset to 0 dB").on_click(run(cmd))),
            None => menu.item(PopupMenuItem::new("Reset to 0 dB").disabled(true)),
        };
        if let Some((label, cmd)) = m.remove.clone() {
            menu = menu.separator().item(PopupMenuItem::new(label).icon(crate::ui::icon("trash")).on_click(run(cmd)));
        }
        menu
    }
}

/// What a mixer strip shows: a track, a bus, the master or a mix.
struct StripView {
    id: Id,
    kind: MixerStrip,
    name: String,
    volume_db: f32,
    muted: bool,
    /// Tracks have a cue button (Live's).
    cue: Option<bool>,
    /// The Editor's tracks have a solo button instead.
    solo: Option<bool>,
    /// A remote guest's track: their source (Live's mixer only).
    guest: Option<Arc<Source>>,
    /// Its effects: id, name, on.
    effects: Vec<(Id, String, bool)>,
    badge: Option<&'static str>,
    /// A track's source (buses, mixes and the master have none).
    source: Option<StripSource>,
    /// Where a track or bus goes and what it sends (mixes and the master have none).
    channel: Option<Channel>,
    /// A mix: whether it's also part of Program.
    mix_to_program: Option<bool>,
    /// Pan (balance, for a mix); none for the master.
    pan: Option<f32>,
    /// Gain before the effects.
    trim: Option<f32>,
    /// The header's colour (0xRRGGBB).
    color: Option<u32>,
}

/// A track's or bus's routing, as the strip shows it.
struct Channel {
    route: Route,
    /// Tracks only.
    invert: Option<bool>,
    mono: Option<bool>,
    record: bool,
    sends: Vec<Send>,
}

/// How the strips are laid out: the same for all of them, so meters line up. Every strip always
/// shows its name, meter, fader, Cue and Mute, and its source at the foot. A short panel then
/// fits the effects (a row and the +), then the routing, then room for the pan and trim knobs in
/// a column (without it they sit two by two with Cue and Mute), each only when the one before it
/// fits (so a panel growing shorter folds the knobs first, then takes away the routing, then the
/// effects, and never brings one back); what's left grows the effects list to its full height,
/// then lengthens the meters.
#[derive(Clone, Copy)]
struct Layout {
    /// The effects list's height (0: hidden; the header shows how many are on).
    fx_h: f32,
    /// The routing section (output, switches, sends) is shown, this tall.
    routing: bool,
    section: f32,
    /// The pan and trim knobs in a column beside the fader (otherwise, two by two with Cue and
    /// Mute, in less height).
    knobs: bool,
    /// The meter and fader area's height.
    levels_h: f32,
}

impl Layout {
    /// For a panel `height` tall (0: not measured yet) whose tallest routing section is `section`.
    fn fit(height: f32, section: f32) -> Self {
        if height < 1.0 {
            return Self { fx_h: FX_H, routing: true, section, knobs: true, levels_h: LEVELS_H };
        }
        // the panel's padding and the strip's border, the header and the foot; the meter's least
        let mut room = height - 18.0 - 30.0 - FOOT_H - LEVELS_MIN;
        // the effects first (what's on a voice matters more than where it's sent)
        // (and nothing else shows before them: a strip too short for them is meter and fader)
        if room < FX_MIN {
            return Self { fx_h: 0.0, routing: false, section, knobs: false, levels_h: LEVELS_MIN + room.max(0.0) };
        }
        let mut fx_h = FX_MIN;
        room -= FX_MIN;
        let routing = room >= section;
        if routing {
            room -= section;
        }
        let knobs = routing && room >= LEVELS_H - LEVELS_MIN;
        if knobs {
            room -= LEVELS_H - LEVELS_MIN;
        }
        // what's left: the effects list at its full height, then the meters
        let grow = room.clamp(0.0, FX_H - FX_MIN);
        fx_h += grow;
        room -= grow;
        let levels_h = if knobs { LEVELS_H } else { LEVELS_MIN } + room;
        Self { fx_h, routing, section, knobs, levels_h }
    }
}

/// How far each part a short panel hides is shown now, for the strips (0 hidden, 1 in full; the
/// knobs: 1 in a column, 0 two by two).
#[derive(Clone, Copy)]
struct Reveal {
    fx: f32,
    routing: f32,
    knobs: f32,
}

/// What's being dragged: a slider along, or a knob up and down from where it started.
#[derive(Clone, Copy)]
enum KnobDrag {
    Slide(Knob),
    Turn { knob: Knob, y0: f32, v0: f32 },
}

/// A small slider on a strip.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Knob {
    Pan(Id),
    Trim(Id),
    /// A strip's send to a mix.
    Send(Id, Id),
}

impl Knob {
    fn range(self) -> (f32, f32) {
        match self {
            Knob::Pan(_) => (-1.0, 1.0),
            Knob::Trim(_) => (-24.0, 24.0),
            Knob::Send(..) => (-60.0, 6.0),
        }
    }

    /// Filled from the middle (pan, trim) rather than the left end (a send's level).
    fn centred(self) -> bool {
        !matches!(self, Knob::Send(..))
    }

    fn reset(self) -> f32 {
        0.0
    }

    fn set(self, p: &Workspace, v: f32) -> Option<Command> {
        match self {
            Knob::Pan(id) => strip_update(p, id, |f| *f.pan = v).or_else(|| {
                let m = p.audio.mix(id)?;
                Some(Command::UpdateMix { mix: AudioMix { pan: v, ..m.clone() } })
            }),
            Knob::Trim(id) => strip_update(p, id, |f| {
                if let Some(t) = f.trim_db {
                    *t = v
                }
            })
            .or_else(|| {
                if id == lightair_model::MASTER_ID {
                    return Some(Command::UpdateMaster { master: Master { trim_db: v, ..p.audio.master.clone() } });
                }
                let m = p.audio.mix(id)?;
                Some(Command::UpdateMix { mix: AudioMix { trim_db: v, ..m.clone() } })
            }),
            Knob::Send(id, mix) => strip_update(p, id, |f| {
                for s in f.sends.iter_mut().filter(|s| s.mix == mix) {
                    s.level_db = v;
                }
            }),
        }
    }
}

/// The fields a track and a bus share, to change either the same way.
struct StripFields<'a> {
    route: &'a mut Route,
    pan: &'a mut f32,
    record: &'a mut bool,
    sends: &'a mut Vec<Send>,
    trim_db: Option<&'a mut f32>,
    invert: Option<&'a mut bool>,
    mono: Option<&'a mut bool>,
}

/// The command that changes a track or bus through `f`.
fn strip_update(p: &Workspace, id: Id, f: impl FnOnce(StripFields)) -> Option<Command> {
    // REC: the flag of what Record records now (the show, or raw)
    let raw = p.outputs.recording.raw;
    if let Some(t) = p.track(id) {
        let mut t = (**t).clone();
        f(StripFields {
            route: &mut t.route,
            pan: &mut t.pan,
            record: if raw { &mut t.record_raw } else { &mut t.record },
            sends: &mut t.sends,
            trim_db: Some(&mut t.trim_db),
            invert: Some(&mut t.invert),
            mono: Some(&mut t.mono),
        });
        return Some(Command::UpdateTrack { track: t });
    }
    let mut b = p.audio.bus(id)?.clone();
    f(StripFields {
        route: &mut b.route,
        pan: &mut b.pan,
        record: if raw { &mut b.record_raw } else { &mut b.record },
        sends: &mut b.sends,
        trim_db: Some(&mut b.trim_db),
        invert: None,
        mono: None,
    });
    Some(Command::UpdateBus { bus: b })
}

/// What a track listens to, for the strip's foot.
struct StripSource {
    icon: &'static str,
    label: String,
    current: TrackSource,
}

/// A track's source, as the strip's source menu offers them.
#[derive(Clone, PartialEq)]
enum TrackSource {
    /// An audio interface the engine opens ("" for the system default).
    Device(String),
    /// Everything the computer plays ("": everything but Lightair), or what one output plays
    /// (Windows: an output device by id, captured through loopback; macOS: a loopback device).
    Desktop(String),
    /// One app (its bundle id; "" until one is chosen).
    App(String),
    /// Something else (a media object, an older capture): kept until another is chosen.
    Other,
}

impl TrackSource {
    fn of(i: &Source) -> Self {
        match i.kind.as_str() {
            // ("default", as some were saved, is the system's too)
            lightair_host::devices::DEVICE_KIND => {
                let d = i.settings["device"].as_str().unwrap_or("");
                TrackSource::Device(if lightair_host::devices::is_system_default(d) { String::new() } else { d.into() })
            }
            kinds::APP_AUDIO => TrackSource::App(i.settings["app"].as_str().unwrap_or("").into()),
            kinds::DESKTOP_AUDIO => {
                let d = i.settings["device"].as_str().unwrap_or("");
                TrackSource::Desktop(if lightair_host::devices::is_system_default(d) { String::new() } else { d.into() })
            }
            _ => TrackSource::Other,
        }
    }

    /// The source it needs: name, kind, settings.
    fn source(&self, app_name: &str) -> (String, &'static str, serde_json::Value) {
        match self {
            TrackSource::Device(d) => (
                lightair_host::devices::device_name(d).unwrap_or_else(|| SYSTEM_DEFAULT.into()),
                lightair_host::devices::DEVICE_KIND,
                json!({ "device": d }),
            ),
            // (the device emptied: settings merge, so one chosen before doesn't stay)
            TrackSource::Desktop(d) if d.is_empty() => ("Desktop audio".into(), kinds::DESKTOP_AUDIO, json!({ "device": "" })),
            TrackSource::Desktop(d) => (desktop_label(d), kinds::DESKTOP_AUDIO, json!({ "device": d })),
            TrackSource::App(b) => (app_name.to_string(), kinds::APP_AUDIO, json!({ "app": b })),
            TrackSource::Other => (String::new(), "", json!({})),
        }
    }
}

/// A source menu entry: picking it points `track` at `to`.
fn source_item(
    track: Id,
    to: TrackSource,
    app: String,
    label: String,
    me: WeakEntity<MixerPanel>,
    on: bool,
) -> gpui_kit::component::menu::PopupMenuItem {
    gpui_kit::component::menu::PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
        if let Some(me) = me.upgrade() {
            me.update(cx, |this, cx| {
                let p = this.doc.workspace(cx);
                if let Some(cmd) = source_cmd(&p, track, &to, &app) {
                    this.exec(cmd, cx);
                }
            });
        }
    })
}

/// A desktop audio source from one output: "Desktop audio · <its name>".
fn desktop_label(device: &str) -> String {
    match crate::slow::DEVICE_NAME.get(&device.to_string()) {
        Some(name) => format!("Desktop audio · {name}"),
        None => "Desktop audio".into(),
    }
}

/// The microphone the OS is set to use (macOS's or Windows' default source).
pub(crate) const SYSTEM_DEFAULT: &str = "System Default";

/// The apps that are open (the Dock's or taskbar's), name and capture id, by name; not
/// Lightair itself.
fn running_apps() -> Vec<(String, String)> {
    lightair_platform::apps::running().into_iter().map(|a| (a.name, a.id)).collect()
}

/// The commands that make `track` listen to `to`: the same kind of source changes its settings;
/// another kind replaces the source (the old one goes if nothing else uses it). The source is
/// named after what it hears; the track keeps its own name, whatever it listens to.
fn source_cmd(p: &Workspace, track: Id, to: &TrackSource, app_name: &str) -> Option<Command> {
    let t = p.track(track)?;
    let old = p.sources.get(&t.source)?;
    let (name, kind, settings) = to.source(app_name);
    if kind.is_empty() {
        return None;
    }
    let mut commands = Vec::new();
    let mut new_track = Track { channels: lightair_model::TrackChannels::All, ..(**t).clone() };
    if old.kind == kind {
        let mut s = old.settings.clone();
        if let (Some(s), Some(n)) = (s.as_object_mut(), settings.as_object()) {
            for (k, v) in n {
                s.insert(k.clone(), v.clone());
            }
        }
        commands.push(Command::SetSourceSettings { source: old.id, settings: s });
        if old.name != name {
            commands.push(Command::RenameSource { source: old.id, name: name.clone() });
        }
    } else {
        let source = Source::new(name.clone(), kind, settings);
        new_track.source = source.id;
        commands.push(Command::AddSource { source });
    }
    let switched = new_track.source != t.source;
    commands.push(Command::UpdateTrack { track: new_track });
    let shown = p.scenes.iter().any(|s| s.objects.iter().any(|l| l.source == Some(old.id)));
    let shared = p.tracks.iter().any(|o| o.id != track && o.source == old.id);
    if switched && !shown && !shared {
        commands.push(Command::RemoveSource { source: old.id });
    }
    Some(Command::Batch { label: "Change audio source".into(), commands })
}

impl StripView {
    fn kind_order(&self) -> u8 {
        match self.kind {
            MixerStrip::Track(_) => 0,
            MixerStrip::Bus(_) => 1,
            MixerStrip::Mix(_) => 2,
            MixerStrip::Master => 3,
        }
    }
}

/// Tracks, then buses, the master, and the mixes.
fn strip_views(p: &Workspace) -> Vec<StripView> {
    // REC shows the flag of what Record records now (the show, or raw)
    let raw = p.outputs.recording.raw;
    let on = |e: &[Effect]| e.iter().map(|e| (e.id, e.name.clone(), e.enabled)).collect::<Vec<_>>();
    let source = |t: &Track| {
        let i = p.sources.get(&t.source)?;
        let current = TrackSource::of(i);
        let (icon, label) = match &current {
            TrackSource::Device(d) => ("mic", crate::slow::DEVICE_NAME.get(d).unwrap_or_else(|| SYSTEM_DEFAULT.into())),
            TrackSource::Desktop(d) if d.is_empty() => ("volume-2", "Desktop audio".into()),
            TrackSource::Desktop(d) => ("volume-2", desktop_label(d)),
            TrackSource::App(b) if b.is_empty() => ("app-window", "Pick an app".into()),
            TrackSource::App(_) => ("app-window", i.name.clone()),
            TrackSource::Other => (ui::source_icon(&i.kind), i.name.clone()),
        };
        Some(StripSource { icon, label, current })
    };
    let mut v: Vec<StripView> = p
        .tracks
        .iter()
        .map(|t| StripView {
            id: t.id,
            kind: MixerStrip::Track(t.id),
            name: t.name.clone(),
            volume_db: t.volume_db,
            muted: t.muted,
            cue: Some(t.cue),
            effects: on(&t.effects),
            badge: None,
            source: source(t),
            channel: Some(Channel {
                route: t.route,
                invert: Some(t.invert),
                mono: Some(t.mono),
                record: if raw { t.record_raw } else { t.record },
                sends: t.sends.clone(),
            }),
            mix_to_program: None,
            pan: Some(t.pan),
            trim: Some(t.trim_db),
            color: t.color,
            solo: None,
            guest: p.sources.get(&t.source).filter(|s| s.kind == crate::shell::guests::KIND).cloned(),
        })
        .collect();
    v.extend(p.audio.buses.iter().map(|b| StripView {
        id: b.id,
        kind: MixerStrip::Bus(b.id),
        name: b.name.clone(),
        volume_db: b.volume_db,
        muted: b.muted,
        cue: Some(b.cue),
        effects: on(&b.effects),
        badge: Some("BUS"),
        source: None,
        channel: Some(Channel {
            route: b.route,
            invert: None,
            mono: None,
            record: if raw { b.record_raw } else { b.record },
            sends: b.sends.clone(),
        }),
        mix_to_program: None,
        pan: Some(b.pan),
        trim: Some(b.trim_db),
        color: b.color,
        solo: None,
        guest: None,
    }));
    v.extend(p.audio.mixes.iter().map(|x| StripView {
        id: x.id,
        kind: MixerStrip::Mix(x.id),
        name: x.name.clone(),
        volume_db: x.volume_db,
        muted: x.muted,
        cue: Some(x.cue),
        effects: on(&x.effects),
        badge: Some("MIX"),
        source: None,
        channel: None,
        mix_to_program: Some(x.to_program),
        pan: Some(x.pan),
        trim: Some(x.trim_db),
        color: x.color,
        solo: None,
        guest: None,
    }));
    // the master last: always the right-most strip
    let m = &p.audio.master;
    v.push(StripView {
        id: lightair_model::MASTER_ID,
        kind: MixerStrip::Master,
        name: "Master".into(),
        volume_db: m.volume_db,
        muted: m.muted,
        cue: Some(m.cue),
        effects: on(&m.effects),
        badge: None, // "Master" says it
        source: None,
        channel: None,
        mix_to_program: None,
        pan: None,
        trim: Some(m.trim_db),
        color: m.color,
        solo: None,
        guest: None,
    });
    v
}

/// The command that sets a strip's fader.
fn volume_cmd(p: &Workspace, kind: MixerStrip, db: f32) -> Option<Command> {
    Some(match kind {
        MixerStrip::Track(track) => Command::SetTrackVolume { track, volume_db: db },
        MixerStrip::Bus(id) => Command::UpdateBus { bus: Bus { volume_db: db, ..p.audio.bus(id)?.clone() } },
        MixerStrip::Mix(id) => Command::UpdateMix { mix: AudioMix { volume_db: db, ..p.audio.mix(id)?.clone() } },
        MixerStrip::Master => Command::UpdateMaster { master: Master { volume_db: db, ..p.audio.master.clone() } },
    })
}

/// Strip colours offered in its menu (0xRRGGBB): readable as a header with white or dark text.
pub(crate) const STRIP_COLOURS: &[(&str, u32)] = &[
    ("Red", 0xE5484D),
    ("Orange", 0xF76B15),
    ("Amber", 0xFFB224),
    ("Green", 0x30A46C),
    ("Teal", 0x12A594),
    ("Blue", 0x0090FF),
    ("Indigo", 0x3E63DD),
    ("Purple", 0x8E4EC6),
    ("Pink", 0xD6409F),
    ("Grey", 0x8B8D98),
];

fn strip_colour(c: u32) -> Hsla {
    Rgba { r: ((c >> 16) & 0xff) as f32 / 255.0, g: ((c >> 8) & 0xff) as f32 / 255.0, b: (c & 0xff) as f32 / 255.0, a: 1.0 }
        .into()
}

/// Relative luminance (0..1): above about 0.6, dark text reads better on it.
fn luminance(c: u32) -> f32 {
    let ch = |v: u32| {
        let x = (v & 0xff) as f32 / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(c >> 16) + 0.7152 * ch(c >> 8) + 0.0722 * ch(c)
}

/// The command that puts a strip in headphones (the cue) or takes it out.
fn cue_cmd(p: &Workspace, kind: MixerStrip, cue: bool) -> Option<Command> {
    Some(match kind {
        MixerStrip::Track(track) => Command::SetTrackCue { track, cue },
        MixerStrip::Bus(id) => Command::UpdateBus { bus: Bus { cue, ..p.audio.bus(id)?.clone() } },
        MixerStrip::Mix(id) => Command::UpdateMix { mix: AudioMix { cue, ..p.audio.mix(id)?.clone() } },
        MixerStrip::Master => Command::UpdateMaster { master: Master { cue, ..p.audio.master.clone() } },
    })
}

/// The command that mutes or unmutes a strip.
fn mute_cmd(p: &Workspace, kind: MixerStrip, muted: bool) -> Option<Command> {
    Some(match kind {
        MixerStrip::Track(track) => Command::SetTrackMuted { track, muted },
        MixerStrip::Bus(id) => Command::UpdateBus { bus: Bus { muted, ..p.audio.bus(id)?.clone() } },
        MixerStrip::Mix(id) => Command::UpdateMix { mix: AudioMix { muted, ..p.audio.mix(id)?.clone() } },
        MixerStrip::Master => Command::UpdateMaster { master: Master { muted, ..p.audio.master.clone() } },
    })
}

/// A level that shows nothing: at or under −90 dB, or no reading at all (not a number).
fn is_quiet(db: f32) -> bool {
    db <= -90.0 || db.is_nan()
}

#[cfg(test)]
mod layout_tests {
    use super::{FX_H, FX_MIN, Layout};

    #[test]
    fn effects_stay_in_view_before_the_rest() {
        let section = 120.0;
        // tall: everything
        let tall = Layout::fit(900.0, section);
        assert!(tall.knobs && tall.routing && tall.fx_h == FX_H);
        // middling: the effects and routing stay, the knobs give way first
        let mid = Layout::fit(420.0, section);
        assert!(mid.fx_h >= FX_MIN, "effects shown at mid height");
        assert!(mid.routing, "routing shown at mid height");
        assert!(!mid.knobs, "the knobs give way before the routing");
        // too short for anything but the meter, fader and source
        let short = Layout::fit(210.0, section);
        assert_eq!(short.fx_h, 0.0);
        assert!(!short.knobs && !short.routing);
        // wherever the effects show, nothing else shows without them; and a part shown at one
        // height is shown at every taller one (shrinking the panel never brings one back)
        // (routing shorter than the knobs, as a track's usually is, and taller)
        for section in [80.0, section] {
            let mut below = Layout::fit(140.0, section);
            for h in (150..1000).step_by(10) {
                let l = Layout::fit(h as f32, section);
                if l.knobs || l.routing {
                    assert!(l.fx_h >= FX_MIN, "at {h}: something shown while the effects aren't");
                }
                assert!(
                    (l.fx_h > 0.0 || below.fx_h == 0.0) && (l.routing || !below.routing) && (l.knobs || !below.knobs),
                    "at {h}: a part shown at {} is hidden",
                    h - 10
                );
                below = l;
            }
        }
    }
}

#[cfg(test)]
mod track_source_tests {
    use super::{TrackSource, desktop_label};
    use lightair_model::{Id, Source, kinds};
    use serde_json::json;

    fn source(kind: &str, settings: serde_json::Value) -> Source {
        Source { id: Id::new(), name: "Track".into(), kind: kind.into(), settings, effects: vec![] }
    }

    /// An output that isn't here (so the test doesn't depend on this computer's devices).
    const GONE: &str = "{0.0.0.00000000}.{aaaaaaaa-0000-0000-0000-00000000dead}";

    /// Desktop audio's settings: no device, "" or "default" is plain desktop audio; an output's id
    /// is what that output plays.
    #[test]
    fn desktop_audio_is_read_from_its_device_setting() {
        for settings in [json!({}), json!({ "device": "" }), json!({ "device": "default" }), json!({ "device": null })] {
            let s = source(kinds::DESKTOP_AUDIO, settings.clone());
            assert!(TrackSource::of(&s) == TrackSource::Desktop(String::new()), "{settings}");
        }
        let s = source(kinds::DESKTOP_AUDIO, json!({ "device": GONE }));
        assert!(TrackSource::of(&s) == TrackSource::Desktop(GONE.into()));
        // an interface's input isn't desktop audio, whatever its device
        let s = source(lightair_host::devices::DEVICE_KIND, json!({ "device": GONE }));
        assert!(TrackSource::of(&s) == TrackSource::Device(GONE.into()));
    }

    /// Plain desktop audio writes an empty device (settings merge: an output chosen before
    /// doesn't stay); one output's writes its id, named after it.
    #[test]
    fn desktop_audio_writes_its_device() {
        let (name, kind, settings) = TrackSource::Desktop(String::new()).source("");
        assert_eq!((name.as_str(), kind, settings), ("Desktop audio", kinds::DESKTOP_AUDIO, json!({ "device": "" })));
        let (name, kind, settings) = TrackSource::Desktop(GONE.into()).source("");
        assert_eq!(kind, kinds::DESKTOP_AUDIO);
        assert_eq!(settings, json!({ "device": GONE }));
        assert_eq!(name, "Desktop audio · Disconnected output");
    }

    /// What's written reads back as what was chosen, also over settings chosen before (merged
    /// in as the source menu does).
    #[test]
    fn desktop_audio_settings_round_trip() {
        let merged = |old: serde_json::Value, new: serde_json::Value| {
            let mut s = old;
            for (k, v) in new.as_object().unwrap() {
                s[k] = v.clone();
            }
            s
        };
        for to in [TrackSource::Desktop(String::new()), TrackSource::Desktop(GONE.into())] {
            let (_, kind, settings) = to.source("");
            assert!(TrackSource::of(&source(kind, settings.clone())) == to, "{settings}");
            for before in [json!({}), json!({ "device": GONE }), json!({ "device": "{0.0.0.00000000}.{other}", "volume": 1 })] {
                let s = merged(before.clone(), settings.clone());
                assert!(TrackSource::of(&source(kind, s.clone())) == to, "{before} then {settings}: {s}");
            }
        }
    }

    /// An output's label: "Desktop audio · <its name>"; the system's default is plain.
    #[test]
    fn desktop_labels() {
        assert_eq!(desktop_label(""), "Desktop audio");
        assert_eq!(desktop_label("default"), "Desktop audio");
        assert_eq!(desktop_label(GONE), "Desktop audio · Disconnected output");
        assert_eq!(desktop_label("Loopback Audio"), "Desktop audio · Loopback Audio");
    }
}
