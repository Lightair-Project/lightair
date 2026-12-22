//! "Zoom and clicks": how one screen zooms, and how the pointer, clicks and keys are drawn on it
//! ([`ScreenZoomPointer`]). One panel for a screen in Live's Inspector and for the same screen in
//! a take in the Editor (docs/plans/raw-takes-as-live.md, 1a and 1d).
//!
//! [`panel`] gives its rows, for the view to put under its own heading: Zoom, Cameras that
//! shrink, then Pointer, Clicks and Keys folded, each with a short summary. What only one of the
//! two has comes in through [`Subject`]. A change hands the whole new look to `change`; sliders
//! are one undo step a drag ([`Host`], with `number_field::Host`'s gestures).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{
    ClickKind, Colour, Id, KeyPosition, KeyStyle, KeyWhich, Scene, ScreenZoomPointer as Look, Workspace,
};

use crate::ui::{self, motion, tok};

/// The space between rows.
const GAP: f32 = 8.0;
/// A label's width: the longest, "Hide when still", fits.
const LABEL_W: f32 = 92.0;
/// A slider's value, beside it.
const VALUE_W: f32 = 38.0;

/// What a new look does.
pub(crate) type Change<V> = Rc<dyn Fn(&mut V, Look, &mut Context<V>)>;

/// A view that shows the panel.
pub(crate) trait Host: crate::number_field::Host {
    fn zoom_clicks(&self) -> &State<Self>;
}

/// What the view keeps for the panel from one frame to the next.
pub(crate) struct State<V> {
    sliders: RefCell<HashMap<String, Bound<V>>>,
    /// The folds opened or shut by hand, by name (else as they start).
    folds: RefCell<HashMap<&'static str, bool>>,
    /// The blocks shown last frame, and until when what changed among them moves.
    shown: RefCell<Vec<(&'static str, bool)>>,
    settling: Cell<Option<Instant>>,
    /// Looks switched off, by their screen: back as they were when switched on again.
    off: RefCell<HashMap<Id, Look>>,
}

impl<V> Default for State<V> {
    fn default() -> Self {
        State {
            sliders: Default::default(),
            folds: Default::default(),
            shown: Default::default(),
            settling: Default::default(),
            off: Default::default(),
        }
    }
}

impl<V> State<V> {
    /// The look `screen` gets as its switch is flipped: none when it has `now`, else the one it
    /// had when it was switched off (a new one's the usual).
    pub(crate) fn flipped(&self, screen: Id, now: Option<&Look>) -> Option<Look> {
        let mut off = self.off.borrow_mut();
        match now {
            Some(look) => {
                off.insert(screen, look.clone());
                None
            }
            None => Some(off.remove(&screen).unwrap_or_default()),
        }
    }
}

/// What a slider's new value does.
type OnChange<V> = Rc<dyn Fn(&mut V, f32, &mut Context<V>)>;

/// A slider bound to a value of the look: made again when the value changes elsewhere.
struct Bound<V> {
    state: Entity<SliderState>,
    value: f32,
    dragging: bool,
    on_change: OnChange<V>,
    _events: Subscription,
}

/// A camera of the screen's scene, for the list of those that shrink.
pub(crate) struct Camera {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) icon: &'static str,
}

/// `scene`'s cameras (this machine's, phones', stills cameras' and guests'; in groups too), front
/// first, as the Hierarchy lists them.
pub(crate) fn cameras(workspace: &Workspace, scene: &Scene) -> Vec<Camera> {
    let kind = |o: &lightair_model::Object| o.source.and_then(|s| workspace.sources.get(&s)).map(|s| s.kind.clone());
    let icon = |kind: &str| match kind {
        lightair_model::kinds::GUEST => "user",
        lightair_model::kinds::PHONE_CAMERA => "smartphone",
        _ => "video",
    };
    scene
        .objects
        .iter()
        .rev()
        .filter_map(|o| kind(o).filter(|k| lightair_model::kinds::is_camera(k)).map(|k| (o, k)))
        .map(|(o, k)| Camera { id: o.id, name: o.name.clone(), icon: icon(&k) })
        .collect()
}

/// The screen the panel is for.
pub(crate) struct Subject<'a> {
    /// Its object (its clip, in the Editor): what the sliders are kept by.
    pub(crate) id: Id,
    pub(crate) look: &'a Look,
    /// The cameras beside it (none: no list).
    pub(crate) cameras: Vec<Camera>,
    /// Zoom offers Toggle, with this under it (its key): only where a key is there to press, or
    /// the look has it already.
    pub(crate) toggle: Option<AnyElement>,
    /// Zoom offers Toggle without a key (a take recorded with it, in the Editor).
    pub(crate) toggles: bool,
    /// "Badge by your pointer": only live.
    pub(crate) badge: bool,
    /// Clicks and keys are being read now, so what macOS must allow for them is asked for.
    pub(crate) live: bool,
    /// How long a key stays after it's let go can be set (in the Editor).
    pub(crate) keys_stay: bool,
    /// What only the Editor has of the pointer, last under it.
    pub(crate) pointer_more: Option<AnyElement>,
}

/// The panel's rows, in one column, and whether they're moving: a heading that holds them to a
/// height lets them have theirs at once meanwhile.
pub(crate) struct Rows {
    pub(crate) rows: Div,
    pub(crate) settling: bool,
}

/// Whether macOS lets Lightair see clicks (Input Monitoring), kept for drawing.
static CAN_LISTEN: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(1), |_| lightair_platform::input::can_listen());

/// Whether Lightair has Accessibility (to tell a text field from other keys), kept for drawing.
static TEXT_FOCUS_ALLOWED: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(1), |_| lightair_host::text_focus::allowed());

/// The blocks that open and shut, app-wide names.
const BLOCKS: [&str; 15] = [
    "zc-listen",
    "zc-zoom",
    "zc-far",
    "zc-hold",
    "zc-field",
    "zc-motion",
    "zc-cameras",
    "zc-camera-list",
    "zc-shrink",
    "zc-pointer",
    "zc-drawn",
    "zc-clicks",
    "zc-sound",
    "zc-keys",
    "zc-caps",
];
const BADGE: &str = "zc-badge";

thread_local! {
    /// The screen the blocks were last drawn for: for another, they're just there, as it has them.
    static DRAWN_FOR: Cell<Option<Id>> = const { Cell::new(None) };
}

/// A frame of the panel being put together.
struct Draw<'a, V: Host> {
    state: &'a State<V>,
    id: Id,
    look: &'a Look,
    change: Change<V>,
    shown: Vec<(&'static str, bool)>,
}

/// The panel's rows for `subject`; `change` is given each new look.
pub(crate) fn panel<V: Host>(state: &State<V>, subject: Subject, change: Change<V>, cx: &mut Context<V>) -> Rows {
    let Subject { id, look, cameras, toggle, toggles, badge, live, keys_stay, pointer_more } = subject;
    if DRAWN_FOR.replace(Some(id)) != Some(id) {
        motion::forget_reveals(&BLOCKS);
        motion::forget_reveals(&[BADGE]);
        state.shown.borrow_mut().clear();
        state.sliders.borrow_mut().retain(|_, s| s.dragging);
    }
    let mut d = Draw { state, id, look, change, shown: Vec::new() };
    let drawn = look.pointer_drawn && !look.pointer_hidden;
    let zooms = look.zoom != Look::ZOOM_OFF;
    let mut rows: Vec<AnyElement> = Vec::new();

    let clicks = look.zoom == Look::ZOOM_CLICKS || (drawn && look.clicks > 0) || look.keys.on;
    rows.push(d.block("zc-listen", live && clicks && !CAN_LISTEN.get(), listen_notice));

    // ---- zoom
    let open = d.is_open("zoom", true);
    rows.push(d.fold("zoom", "Zoom", open, zoom_summary(look), zoom_tip(look.zoom), cx));
    let mut modes = vec![
        ("Off", look.zoom == Look::ZOOM_OFF, d.with(|l| l.zoom = Look::ZOOM_OFF)),
        ("On clicks", look.zoom == Look::ZOOM_CLICKS, d.with(|l| l.zoom = Look::ZOOM_CLICKS)),
        ("Always", look.zoom == Look::ZOOM_ALWAYS, d.with(|l| l.zoom = Look::ZOOM_ALWAYS)),
    ];
    if toggle.is_some() || toggles || look.zoom == Look::ZOOM_TOGGLE {
        modes.push(("Toggle", look.zoom == Look::ZOOM_TOGGLE, d.with(|l| l.zoom = Look::ZOOM_TOGGLE)));
    }
    let modes = d.pick("zc-zoom-when", modes, cx);
    let far = [("1.5×", 1.5f32), ("2×", 2.0), ("2.5×", 2.5), ("3×", 3.0)]
        .map(|(n, v)| (n, (look.zoom_scale - v).abs() < 0.01, d.with(|l| l.zoom_scale = v)));
    let far = d.pick("zc-zoom-far", far.into(), cx);
    let far = d.block("zc-far", zooms, || {
        column()
            .children(toggle.filter(|_| look.zoom == Look::ZOOM_TOGGLE).map(|key| row("Key", "", key)))
            .child(row("How far", "", far))
    });
    let hold = d.slider("hold", (0.5, 8.0, 0.25), look.zoom_hold_s, |l, v| l.zoom_hold_s = v, cx);
    let typing = d.switch("zc-typing", look.zoom_typing, d.with(|l| l.zoom_typing = !l.zoom_typing), cx);
    // telling a text field from other keys needs Accessibility
    let field = d.block("zc-field", live && look.zoom_typing && !TEXT_FOCUS_ALLOWED.get(), field_notice);
    let hold = d.block("zc-hold", look.zoom == Look::ZOOM_CLICKS, || {
        column()
            .child(slider_row("Stays in", "How long it stays in after the last click.", hold, seconds(look.zoom_hold_s)))
            .child(row(
                "Typing",
                "Typing into a text field zooms in too, at its caret, and stays in while the keys keep coming. Keys pressed anywhere else don't.",
                left(typing),
            ))
            .child(field)
    });
    let motions = [
        ("Focused", look.zoom_motion < 0.34, 0.15),
        ("Balanced", (0.34..0.67).contains(&look.zoom_motion), 0.5),
        ("Smooth", look.zoom_motion >= 0.67, 0.85),
    ]
    .map(|(n, on, v)| (n, on, d.with(|l| l.zoom_motion = v)));
    let motions = d.pick("zc-zoom-motion", motions.into(), cx);
    let motions = d.block("zc-motion", zooms, || {
        column().child(row(
            "Motion",
            "How it moves in, out and after the pointer: Focused is quick, Smooth is slow.",
            motions,
        ))
    });
    rows.push(d.block("zc-zoom", open, || column().child(modes).child(far).child(hold).child(motions)));

    // ---- the cameras that shrink
    let any = !cameras.is_empty();
    let ticked: Vec<&Camera> = cameras.iter().filter(|c| look.shrink.contains(&c.id)).collect();
    let open = d.is_open("cameras", true);
    let summary = match ticked.len() {
        0 => "None".to_string(),
        1 => format!("{} · {}", ticked[0].name, percent(look.shrink_to)),
        n => format!("{n} · {}", percent(look.shrink_to)),
    };
    let heading = d.fold(
        "cameras",
        "Cameras that shrink",
        open,
        summary,
        "A ticked camera gets smaller while this screen is zoomed in, towards the corner it's nearest, and comes back as it zooms out. It keeps its place in the scene.",
        cx,
    );
    let some = !ticked.is_empty();
    let list = cameras.iter().map(|c| d.camera(c, cx)).collect::<Vec<_>>();
    let shrink = d.slider("shrink", (0.3, 0.95, 0.05), look.shrink_to, |l, v| l.shrink_to = v, cx);
    let shrink = d.block("zc-shrink", some, || {
        column().child(slider_row(
            "Shrink to",
            "Their size with the screen zoomed all the way in.",
            shrink,
            percent(look.shrink_to),
        ))
    });
    let list = d
        .block("zc-camera-list", open, || column().child(div().flex().flex_col().gap_1().children(list)).child(shrink));
    if any {
        rows.push(d.block("zc-cameras", zooms, || column().child(heading).child(list)));
    }

    // ---- the pointer
    let open = d.is_open("pointer", false);
    let summary = match (look.pointer_hidden, look.pointer_drawn) {
        (true, _) => "Hidden".to_string(),
        (_, true) => format!("Drawn · {}", times(look.pointer_size)),
        _ => "As captured".to_string(),
    };
    rows.push(d.fold(
        "pointer",
        "Pointer",
        open,
        summary,
        "As captured: the screen's own pointer. Drawn: Lightair draws it, bigger, smoother and styled. Hidden: no pointer on the screen, and no clicks drawn.",
        cx,
    ));
    let how = vec![
        (
            "As captured",
            !look.pointer_drawn && !look.pointer_hidden,
            d.with(|l| (l.pointer_drawn, l.pointer_hidden) = (false, false)),
        ),
        ("Drawn", drawn, d.with(|l| (l.pointer_drawn, l.pointer_hidden) = (true, false))),
        ("Hidden", look.pointer_hidden, d.with(|l| l.pointer_hidden = true)),
    ];
    let how = d.pick("zc-pointer-how", how, cx);
    let styles = [("Pointer", 0), ("Dot", 1), ("Ring", 2)]
        .map(|(n, v)| (n, look.pointer_style == v, d.with(|l| l.pointer_style = v)));
    let styles = d.pick("zc-pointer-style", styles.into(), cx);
    let size = d.slider("size", (0.5, 4.0, 0.1), look.pointer_size, |l, v| l.pointer_size = v, cx);
    let smooth = d.slider("smooth", (0.0, 1.0, 0.05), look.pointer_smoothing, |l, v| l.pointer_smoothing = v, cx);
    let idle = d.slider("idle", (0.0, 10.0, 0.5), look.pointer_idle_s, |l, v| l.pointer_idle_s = v, cx);
    let tilt = d.switch("zc-tilt", look.pointer_tilt, d.with(|l| l.pointer_tilt = !l.pointer_tilt), cx);
    let colours = d.colours(cx);
    let details = d.block("zc-drawn", drawn, || {
        column()
            .child(row("Look", "", styles))
            .child(slider_row("Size", "", size, times(look.pointer_size)))
            .child(slider_row(
                "Smoothing",
                "Rounds off small hand shakes. Higher feels floatier.",
                smooth,
                percent(look.pointer_smoothing),
            ))
            .child(slider_row(
                "Hide when still",
                "Fades the pointer out once it has been still for this long.",
                idle,
                if look.pointer_idle_s <= 0.0 { "never".into() } else { seconds(look.pointer_idle_s) },
            ))
            .child(row("Tilt moving", "", left(tilt)))
            .child(row("Colour", "The dot, the ring and the click circle.", colours))
    });
    rows.push(d.block("zc-pointer", open, || column().child(how).child(details).children(pointer_more)));

    // ---- clicks
    let open = d.is_open("clicks", false);
    let shape = if drawn {
        ["None", "Circle", "Ripple"].get(look.clicks as usize).copied().unwrap_or("Ripple")
    } else {
        "None"
    };
    let summary = match (shape, look.click_sound.on) {
        ("None", true) => "Sound".to_string(),
        (shape, true) => format!("{shape} · Sound"),
        (shape, false) => shape.to_string(),
    };
    rows.push(d.fold(
        "clicks",
        "Clicks",
        open,
        summary,
        "How a click shows: a circle under the pointer, or a ripple.",
        cx,
    ));
    let shapes = if drawn {
        let shapes =
            [("None", 0), ("Circle", 1), ("Ripple", 2)].map(|(n, v)| (n, look.clicks == v, d.with(|l| l.clicks = v)));
        d.pick("zc-clicks-shape", shapes.into(), cx).into_any_element()
    } else {
        note("Clicks are drawn when Pointer is Drawn.").into_any_element()
    };
    let sound = look.click_sound;
    let on = d.switch("zc-sound-on", sound.on, d.with(|l| l.click_sound.on = !sound.on), cx);
    let kinds =
        ClickKind::ALL.iter().map(|k| (k.name(), sound.kind == *k, d.with(|l| l.click_sound.kind = *k))).collect();
    let kinds = d.pick("zc-sound-kind", kinds, cx);
    let play = Button::new("zc-sound-play")
        .icon(ui::icon("play"))
        .ghost()
        .xsmall()
        .tooltip("Play this sound")
        .on_click(move |_, _, _| lightair_render::clicks::preview(sound.kind, sound.volume));
    let volume = d.slider("volume", (0.0, 1.0, 0.05), sound.volume, |l, v| l.click_sound.volume = v, cx);
    let details = d.block("zc-sound", sound.on, || {
        column()
            .child(row(
                "Kind",
                "Soft is a low thump, Tick is short and dry, Key is a press and its release, Pop is a bubble.",
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(kinds))
                    .child(div().flex_none().child(play)),
            ))
            .child(slider_row("Volume", "", volume, percent(sound.volume)))
    });
    rows.push(d.block("zc-clicks", open, || {
        column()
            .child(shapes)
            .child(row(
                "Sound",
                "Plays a sound at each click when a recording's parts play or export in the Editor. It isn't written into its files.",
                left(on),
            ))
            .child(details)
    }));

    // ---- keys
    let k = look.keys;
    let open = d.is_open("keys", false);
    let which = |w| if w == KeyWhich::All { "All keys" } else { "Shortcuts" };
    rows.push(d.fold(
        "keys",
        "Keys",
        open,
        if k.on { which(k.which).into() } else { "Off".into() },
        "Draws the keys you press over the screen, so viewers can follow your shortcuts. Keys typed into password fields are never shown or recorded. With Raw on, a recording keeps its keys, so how they look can be changed in the Editor.",
        cx,
    ));
    let on = d.switch("zc-keys-on", k.on, d.with(|l| l.keys.on = !k.on), cx);
    let whiches = [KeyWhich::Shortcuts, KeyWhich::All].map(|w| (which(w), k.which == w, d.with(|l| l.keys.which = w)));
    let whiches = d.pick("zc-keys-which", whiches.into(), cx);
    let styles = [
        ("Dark", KeyStyle::Dark),
        ("Light", KeyStyle::Light),
        ("Outline", KeyStyle::Outline),
        ("Plain", KeyStyle::Plain),
    ]
    .map(|(n, s)| (n, k.style == s, d.with(|l| l.keys.style = s)));
    let styles = d.pick("zc-keys-style", styles.into(), cx);
    let places = d.places(cx);
    let size = d.slider("keys-size", (0.5, 2.0, 0.1), k.size, |l, v| l.keys.size = v, cx);
    let stay = k.stay_ms as f32 / 1000.0;
    let stays = keys_stay.then(|| {
        let slider =
            d.slider("keys-stay", (0.3, 3.0, 0.1), stay, |l, v| l.keys.stay_ms = (v * 1000.0).round() as u32, cx);
        slider_row("Stays", "How long a key stays after you let go.", slider, seconds(stay))
    });
    let details = d.block("zc-caps", k.on, || {
        column()
            .child(row(
                "Which",
                "Shortcuts: keys held with ⌘, ⌃ or ⌥, and Return, Esc, Tab, the arrows and function keys. All keys also shows typed letters, grouped into words.",
                whiches,
            ))
            .child(row("Style", "", styles))
            .child(row("Position", "Where the keys sit over the picture. They stay put while the picture zooms.", places))
            .child(slider_row("Size", "", size, percent(k.size)))
            .children(stays)
    });
    rows.push(d.block("zc-keys", open, || column().child(row("Show", "", left(on))).child(details)));

    // ---- the badge
    if badge {
        let on = d.switch("zc-badge-on", look.zoom_badge, d.with(|l| l.zoom_badge = !l.zoom_badge), cx);
        rows.push(d.block(BADGE, zooms, || {
            column().child(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(24.))
                    // (in line with the folds' names)
                    .pl(px(18.))
                    .gap_2()
                    .child(
                        named("Badge by your pointer", "While viewers see the zoom, a badge by your pointer says so. Only you see it: it's never in the picture.")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(tok::text()),
                    )
                    .child(on),
            )
        }));
    }

    // what opened or shut since last frame moves for a moment
    let now = Instant::now();
    let shown = d.shown;
    if *state.shown.borrow() != shown {
        let was = state.shown.replace(shown);
        if !was.is_empty() {
            state
                .settling
                .set(Some(now + motion::BASE.mul_f32(motion::slowed()) + std::time::Duration::from_millis(50)));
        }
    }
    let settling = state.settling.get().is_some_and(|until| now < until);
    // (one column that never gives: a block easing open would be squeezed by a heading's height)
    Rows { rows: column().flex_none().children(rows), settling }
}

impl<V: Host> Draw<'_, V> {
    /// The look with `f` done to it.
    fn with(&self, f: impl FnOnce(&mut Look)) -> Look {
        let mut look = self.look.clone();
        f(&mut look);
        look
    }

    /// A block that opens and shuts, with the gap above it.
    fn block(&mut self, id: &'static str, shown: bool, content: impl FnOnce() -> Div) -> AnyElement {
        self.shown.push((id, shown));
        motion::reveal(id, GAP, shown, content)
    }

    fn is_open(&self, fold: &'static str, at_first: bool) -> bool {
        self.state.folds.borrow().get(fold).copied().unwrap_or(at_first)
    }

    /// A part's name, which folds it; shut, with what it's set to at the right.
    fn fold(
        &self,
        id: &'static str,
        name: &'static str,
        open: bool,
        summary: String,
        tip: &'static str,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let eid = ElementId::Name(format!("zc-fold-{id}").into());
        let turn = motion::remembered(&eid, if open { 1.0 } else { 0.0 }, Instant::now());
        let now = Instant::now();
        div()
            .id(eid)
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(24.))
            .cursor_pointer()
            .child(ui::disclosure(turn.value(now)).flex_none().size(px(12.)).text_color(tok::text_tertiary()))
            .child(named(name, tip).flex_none().font_weight(FontWeight::SEMIBOLD).text_color(tok::text()))
            .when(!open, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_size(px(11.))
                        .text_color(tok::text_secondary())
                        .child(summary),
                )
            })
            // (out of the row: it would push the summary off the edge by a gap)
            .child(div().absolute().child(motion::ticking(turn.moving(now))))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.zoom_clicks().folds.borrow_mut().insert(id, !open);
                cx.notify();
            }))
            .into_any_element()
    }

    /// One of several: (label, chosen, the look with it).
    fn pick(&self, id: &'static str, options: Vec<(&'static str, bool, Look)>, cx: &mut Context<V>) -> Div {
        let change = self.change.clone();
        let (names, looks): (Vec<_>, Vec<_>) = options.into_iter().map(|(n, on, look)| ((n, on), look)).unzip();
        choices(id, names, move |this, i, cx| change(this, looks[i].clone(), cx), cx)
    }

    fn switch(&self, id: &'static str, on: bool, look: Look, cx: &mut Context<V>) -> Stateful<Div> {
        let change = self.change.clone();
        ui::switch_small(id, on).on_click(cx.listener(move |this, _, _, cx| change(this, look.clone(), cx)))
    }

    /// A slider of the look's: one undo step a drag.
    fn slider(
        &self,
        key: &'static str,
        (min, max, step): (f32, f32, f32),
        value: f32,
        set: impl Fn(&mut Look, f32) + 'static,
        cx: &mut Context<V>,
    ) -> Slider {
        let key = format!("{}:{key}", self.id);
        let (look, change) = (self.look.clone(), self.change.clone());
        let on_change: OnChange<V> = Rc::new(move |this, v, cx| {
            let mut look = look.clone();
            set(&mut look, v);
            change(this, look, cx);
        });
        let mut sliders = self.state.sliders.borrow_mut();
        if let Some(s) = sliders.get_mut(&key).filter(|s| s.dragging || (s.value - value).abs() <= f32::EPSILON) {
            s.on_change = on_change;
            return Slider::new(&s.state);
        }
        let state = cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
        let k = key.clone();
        let events = cx.subscribe(&state, move |this, _, ev: &SliderEvent, cx| {
            let (v, release) = match ev {
                SliderEvent::Change(v) => (v.end(), false),
                SliderEvent::Release(v) => (v.end(), true),
            };
            let (first, on_change) = {
                let mut sliders = this.zoom_clicks().sliders.borrow_mut();
                let Some(s) = sliders.get_mut(&k) else { return };
                let first = !s.dragging;
                s.dragging = !release;
                s.value = v;
                (first, s.on_change.clone())
            };
            if first {
                this.begin_gesture(cx);
            }
            on_change(this, v, cx);
            if release {
                this.end_gesture(cx);
            }
        });
        let slider = Slider::new(&state);
        sliders.insert(key, Bound { state, value, dragging: false, on_change, _events: events });
        slider
    }

    /// A camera, ticked when it shrinks.
    fn camera(&self, c: &Camera, cx: &mut Context<V>) -> Stateful<Div> {
        let on = self.look.shrink.contains(&c.id);
        let look = self.with(|l| {
            l.shrink.retain(|x| *x != c.id);
            if !on {
                l.shrink.push(c.id);
            }
        });
        let change = self.change.clone();
        ticked(&format!("zc-camera-{}", c.id), c, on)
            .on_click(cx.listener(move |this, _, _, cx| change(this, look.clone(), cx)))
    }

    /// The pointer's colour: the palette, and the one it has when that's another.
    fn colours(&self, cx: &mut Context<V>) -> Div {
        let current = self.look.pointer_color.rgb_u32();
        let palette = crate::shell::PALETTE;
        let own = (!palette.contains(&current)).then_some(current);
        let mut row = div().flex().flex_wrap().gap(px(if own.is_some() { 2. } else { 4. }));
        for (i, rgb) in own.into_iter().chain(palette.iter().copied()).enumerate() {
            let look = self.with(|l| l.pointer_color = Colour::rgb(rgb));
            let change = self.change.clone();
            row = row.child(
                div()
                    .id(("zc-colour", i))
                    .flex_none()
                    .size(px(20.))
                    .p(px(1.))
                    .rounded(px(6.))
                    .border_2()
                    .border_color(if current == rgb { tok::text() } else { gpui_kit::transparent_black() })
                    .cursor_pointer()
                    .child(
                        div()
                            .size_full()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(tok::wash_strong())
                            .bg(gpui_kit::rgb(rgb)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| change(this, look.clone(), cx))),
            );
        }
        row
    }

    /// Where the keys sit: the picture's six places.
    fn places(&self, cx: &mut Context<V>) -> Div {
        use KeyPosition as P;
        let rows = [
            [("Top left", P::TopLeft), ("Top", P::TopCentre), ("Top right", P::TopRight)],
            [("Bottom left", P::BottomLeft), ("Bottom", P::BottomCentre), ("Bottom right", P::BottomRight)],
        ];
        div().flex().flex_col().gap(px(3.)).py(px(2.)).children(rows.into_iter().enumerate().map(|(y, places)| {
            div().flex().gap(px(3.)).children(places.into_iter().enumerate().map(|(x, (name, at))| {
                let on = self.look.keys.position == at;
                let look = self.with(|l| l.keys.position = at);
                let change = self.change.clone();
                div()
                    .id(("zc-place", y * 3 + x))
                    .w(px(30.))
                    .h(px(15.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .bg(if on { tok::interactive() } else { tok::border_strong() })
                    .when(!on, |d| d.hover(|d| d.bg(tok::text_tertiary())))
                    .tooltip(ui::tip(name))
                    .on_click(cx.listener(move |this, _, _, cx| change(this, look.clone(), cx)))
            }))
        }))
    }
}

/// One of several, side by side: each (label, chosen), as wide as its words ask, so a long one
/// isn't cut beside short ones; `pick` is given the one clicked.
pub(crate) fn choices<V: 'static>(
    id: &'static str,
    options: Vec<(&'static str, bool)>,
    pick: impl Fn(&mut V, usize, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Div {
    let now = Instant::now();
    let pick = Rc::new(pick);
    let mut row = div().w_full().flex().min_w_0().gap_0p5().p_0p5().rounded(px(6.)).bg(tok::bg_raised());
    for (i, (label, on)) in options.into_iter().enumerate() {
        let eid = ElementId::from((id, i));
        let lit = motion::remembered(&eid, if on { 1.0 } else { 0.0 }, now);
        let pick = pick.clone();
        row = row.child(
            div()
                .id(eid)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w_0()
                .px_1()
                .truncate()
                .text_center()
                .py_1()
                .rounded(px(4.))
                .text_size(px(11.))
                .cursor_pointer()
                .bg(tok::border_strong().opacity(lit.value(now)))
                .text_color(motion::mix_color(tok::text_secondary(), tok::text(), lit.value(now)))
                .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.hover(|d| d.text_color(tok::text())))
                .child(label)
                .child(motion::ticking(lit.moving(now)))
                .when(!on, |d| d.on_click(cx.listener(move |this, _, _, cx| pick(this, i, cx)))),
        );
    }
    row
}

/// A camera's row with its tick, on or not (the caller says what a click does).
pub(crate) fn ticked(id: &str, c: &Camera, on: bool) -> Stateful<Div> {
    let now = Instant::now();
    let eid = ElementId::Name(id.to_string().into());
    let lit = motion::remembered(&eid, if on { 1.0 } else { 0.0 }, now);
    let t = lit.value(now);
    div()
        .id(eid)
        .flex()
        .items_center()
        .gap_2()
        .h(px(26.))
        .cursor_pointer()
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .border_1()
                .border_color(motion::mix_color(tok::text_tertiary(), tok::ok(), t))
                .bg(tok::ok().opacity(t))
                .when(on, |d| d.child(ui::icon("check").size(px(12.)).text_color(rgb(0x0B0B0F)))),
        )
        .child(ui::icon(c.icon).flex_none().size(px(14.)).text_color(tok::text_secondary()))
        .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text()).child(c.name.clone()))
        .child(div().absolute().child(motion::ticking(lit.moving(now))))
}

fn column() -> Div {
    div().flex().flex_col().gap(px(GAP))
}

/// A name, with what it does on hover.
fn named(name: &'static str, tip: &'static str) -> Stateful<Div> {
    div().id(name).text_size(px(12.)).child(name).when(!tip.is_empty(), |d| d.tooltip(ui::tip(tip)))
}

/// A setting's name, then its control.
pub(crate) fn row(name: &'static str, tip: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(24.))
        .child(named(name, tip).w(px(LABEL_W)).flex_none().text_color(tok::text_secondary()))
        .child(div().flex_1().min_w_0().child(control))
}

/// A setting's name over its control, which has the whole width: several words side by side.
pub(crate) fn stacked(name: &'static str, tip: &'static str, control: impl IntoElement) -> Div {
    let name = div().flex().child(named(name, tip).text_color(tok::text_secondary()));
    div().flex().flex_col().gap_1().child(name).child(control)
}

fn slider_row(name: &'static str, tip: &'static str, slider: Slider, value: String) -> Div {
    let value = div()
        .flex_none()
        .w(px(VALUE_W))
        .text_right()
        .text_size(px(11.))
        .font_family(ui::MONO)
        .text_color(tok::text_secondary())
        .child(value);
    row(name, tip, div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(slider)).child(value))
}

/// A control at its row's left, at its own size.
fn left(control: impl IntoElement) -> Div {
    div().flex().child(control)
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn seconds(v: f32) -> String {
    format!("{v:.1} s")
}

/// "2×", "1.5×".
pub(crate) fn times(v: f32) -> String {
    let v = (v * 10.0).round() / 10.0;
    if v.fract() == 0.0 { format!("{v:.0}×") } else { format!("{v:.1}×") }
}

fn zoom_summary(look: &Look) -> String {
    let when = match look.zoom {
        Look::ZOOM_CLICKS => "On clicks",
        Look::ZOOM_ALWAYS => "Always",
        Look::ZOOM_TOGGLE => "Toggle",
        _ => return "Off".into(),
    };
    format!("{when} · {}", times(look.zoom_scale))
}

fn zoom_tip(zoom: i64) -> &'static str {
    match zoom {
        Look::ZOOM_CLICKS => {
            "On clicks: zooms in where you click on this screen, follows the pointer, then goes back out once you stop."
        }
        Look::ZOOM_TOGGLE => {
            "Toggle: press the key to zoom in and follow the pointer; press it again to zoom back out. Clicks don't zoom."
        }
        Look::ZOOM_ALWAYS => "Always: zoomed in, the view following the pointer.",
        _ => {
            "Off: the screen as it is. On clicks zooms in where you click; Always stays in, following the pointer; Toggle follows while a key has it on."
        }
    }
}

fn note(text: &'static str) -> Div {
    // (min_w_0: in a row, it wraps instead of running past the edge)
    div().min_w_0().text_size(px(11.)).text_color(tok::text_tertiary()).child(text)
}

/// Something macOS must allow first, and the button that shows where.
fn notice(lines: [&'static str; 2], button: Button) -> Div {
    let text = |t: &'static str| note(t).text_color(tok::text_secondary());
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
                .child(text(lines[0]))
                .child(button.label("Allow in Settings…").icon(ui::icon("external-link")).xsmall().outline())
                .when(!lines[1].is_empty(), |d| d.child(note(lines[1]))),
        )
}

/// Clicks and keys need the OS to let Lightair see them.
fn listen_notice() -> Div {
    notice(
        [
            "Clicks and keys need Input Monitoring for Lightair. Until it's on, zooms don't follow clicks, and clicks and keys aren't drawn.",
            "Switch Lightair on in the list. macOS may ask you to quit and reopen it.",
        ],
        // asks macOS (which lists Lightair in the pane, off), then shows the pane to turn it on there
        Button::new("zc-input-monitoring").on_click(|_, _, _| {
            if !lightair_platform::input::request_listen() {
                lightair_platform::input::open_input_monitoring_settings();
            }
        }),
    )
}

fn field_notice() -> Div {
    notice(
        [
            "To zoom only when you type into a text field, Lightair needs Accessibility. Until it's on, any key zooms in.",
            "",
        ],
        Button::new("zc-accessibility").on_click(|_, _, _| lightair_host::text_focus::ask()),
    )
}
