//! The Scopes panel (docs/plans/scopes.md, E1-04): the picture the Program viewer shows, after the
//! grade, measured as a waveform, an RGB parade, a vectorscope and a histogram, or all four, with
//! a readout (lowest and highest codes, clipped highlights) and the viewer's False colour.
//!
//! The measuring is `lightair_render::scopes`, on the GPU, inside the renderer that draws the
//! viewer's frames: it runs only when a frame has just been drawn (a seek, a drag, a grade edit; at
//! most 15 times a second while playing) and only while this panel is the tab shown. Closed, it
//! costs nothing; at rest, nothing is drawn. The panel keeps the last pictures and draws them again
//! only when a new set comes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use lightair_render::scopes::{ScopeKind, ScopeLink, ScopeSettings, ScopeStats};

use gpui_kit::component::Selectable;

use super::*;

/// What the panel holds: the link to the viewer's renderer, the choices, and the pictures drawn.
pub(crate) struct ScopesState {
    pub link: ScopeLink,
    settings: ScopeSettings,
    /// The scale in percent, not codes (0 to 255).
    percent: bool,
    targets_full: bool,
    skin_line: bool,
    legal: bool,
    /// What the link was last asked for (the panel is shown); `None` when closed.
    asked: Option<ScopeSettings>,
    /// The set of pictures shown, and their images.
    shown: u64,
    /// The fingerprint of the set shown (a panel polling for new pictures draws only on a change).
    shown_signature: u64,
    images: Vec<(ScopeKind, Arc<RenderImage>)>,
    stats: Option<ScopeStats>,
    /// The body's size in pixels, measured as it's drawn, and the panel's width.
    body: Rc<Cell<(f32, f32)>>,
    width: Rc<Cell<f32>>,
    /// The brightness slider's place, and whether it's being dragged.
    bar: Rc<RefCell<Option<Bounds<Pixels>>>>,
    dragging: bool,
}

fn kind_name(k: ScopeKind) -> &'static str {
    match k {
        ScopeKind::Waveform => "waveform",
        ScopeKind::Parade => "parade",
        ScopeKind::Vectorscope => "vectorscope",
        ScopeKind::Histogram => "histogram",
    }
}

impl ScopesState {
    pub fn new() -> ScopesState {
        let p = crate::prefs::load_from(&crate::prefs::path()).editor.scopes;
        let kind = [ScopeKind::Waveform, ScopeKind::Parade, ScopeKind::Vectorscope, ScopeKind::Histogram]
            .into_iter()
            .find(|k| kind_name(*k) == p.kind)
            .unwrap_or_default();
        let link = ScopeLink::new();
        // (test copies: false colour on from the start, for a capture)
        link.set_false_colour(crate::secrets::hook_var("LIGHTAIR_FALSE_COLOUR").is_some());
        ScopesState {
            link,
            settings: ScopeSettings {
                kind,
                all: p.all,
                wave_rgb: p.wave_rgb,
                hist_rgb: p.hist_rgb,
                separate: p.separate,
                brightness: p.brightness.clamp(0.2, 3.0),
            },
            percent: p.percent,
            targets_full: p.targets_full,
            skin_line: p.skin_line,
            legal: p.legal,
            asked: None,
            shown: 0,
            shown_signature: 0,
            images: Vec::new(),
            stats: None,
            body: Default::default(),
            width: Default::default(),
            bar: Default::default(),
            dragging: false,
        }
    }

    /// Whether the link holds pictures the panel doesn't show yet (and not just the same again).
    pub(crate) fn has_news(&self) -> bool {
        self.asked.is_some()
            && self.link.latest().is_some_and(|f| f.signature != self.shown_signature || f.settings != self.settings)
    }

    fn save(&self) {
        let mut p = crate::prefs::load_from(&crate::prefs::path());
        let s = &self.settings;
        p.editor.scopes = crate::prefs::ScopesPrefs {
            kind: kind_name(s.kind).into(),
            all: s.all,
            wave_rgb: s.wave_rgb,
            hist_rgb: s.hist_rgb,
            separate: s.separate,
            brightness: s.brightness,
            percent: self.percent,
            targets_full: self.targets_full,
            skin_line: self.skin_line,
            legal: self.legal,
        };
        let _ = crate::prefs::save_to(&crate::prefs::path(), &p);
    }
}

/// The three channels' colours.
fn channel(i: usize) -> Hsla {
    match i {
        0 => rgb(0xFF5450).into(),
        1 => rgb(0x52EB6B).into(),
        _ => rgb(0x578FFF).into(),
    }
}

/// A point of the vectorscope for R'G'B' (0 to 1): across and down, as fractions of its square.
fn chroma_at(r: f32, g: f32, b: f32) -> (f32, f32) {
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    (0.5 + (b - y) / 1.8556, 0.5 - (r - y) / 1.5748)
}

/// The vectorscope's colour targets: letter, R'G'B'.
const TARGETS: [(&str, [f32; 3]); 6] = [
    ("R", [1.0, 0.0, 0.0]),
    ("Yl", [1.0, 1.0, 0.0]),
    ("G", [0.0, 1.0, 0.0]),
    ("Cy", [0.0, 1.0, 1.0]),
    ("B", [0.0, 0.0, 1.0]),
    ("Mg", [1.0, 0.0, 1.0]),
];

/// What the Scopes panel needs of the view hosting it: the Editor's session, or the Studio's
/// dock panel. The drawing is all here; a host gives its state and what to do when the panel
/// asks for frames.
pub(crate) trait ScopesHost: Sized + 'static {
    fn scopes_state(&self) -> &ScopesState;
    fn scopes_state_mut(&mut self) -> &mut ScopesState;
    /// Whether there is anything to measure (else the panel says why not).
    fn scopes_have_frames(&self) -> bool;
    /// The panel asked for scopes (or asked for others): the host makes sure a frame comes.
    fn scopes_asked(&mut self, cx: &mut Context<Self>);

    /// Whether the host draws the header row itself (the source, All four, ⋯): the bar then holds
    /// only the kinds, across the full width.
    fn scopes_own_header(&self) -> bool {
        false
    }

    /// The width under which the kinds become a menu (and, with an own header, All four goes in it).
    fn scopes_compact_below(&self) -> f32 {
        if self.scopes_own_header() { 340.0 } else { 440.0 }
    }

    /// Whether the panel is narrow (measured from its layout bounds; it draws again when that changes).
    fn scopes_compact(&self) -> bool {
        let w = self.scopes_state().width.get();
        w > 0.0 && w < self.scopes_compact_below()
    }

    /// The panel is the tab shown no more: the measuring stops.
    fn scopes_deactivate(&mut self, cx: &mut Context<Self>) {
        let st = self.scopes_state_mut();
        st.link.want(None);
        st.asked = None;
        st.shown = 0;
        st.shown_signature = 0;
        st.stats = None;
        for (_, image) in st.images.drain(..) {
            cx.drop_image(image, None);
        }
    }

    /// A choice changed: kept for next time, and the frame measured again.
    fn scopes_changed(&mut self, cx: &mut Context<Self>) {
        self.scopes_state().save();
        cx.notify();
    }

    fn scopes_pane_of(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // shown: the renderer is asked for it, and (at rest) for the frame on show
        let settings = self.scopes_state().settings;
        if self.scopes_state().asked != Some(settings) {
            let st = self.scopes_state_mut();
            st.asked = Some(settings);
            st.link.want(Some(settings));
            self.scopes_asked(cx);
        }
        // the newest pictures, as images
        let latest = self.scopes_state().link.latest();
        if let Some(f) = latest.filter(|f| f.generation != self.scopes_state().shown && f.settings == settings) {
            let images: Vec<_> =
                f.pictures.iter().filter_map(|p| Some((p.kind, image_of(p.bgra.clone(), p.size)?))).collect();
            let st = self.scopes_state_mut();
            for (_, old) in std::mem::replace(&mut st.images, images) {
                cx.drop_image(old, None);
            }
            st.shown = f.generation;
            st.shown_signature = f.signature;
            st.stats = Some(f.stats);
        }
        let st = self.scopes_state();
        let (width, body) = (st.width.clone(), st.body.clone());
        let compact = self.scopes_compact();
        let (me, below) = (cx.entity().downgrade(), self.scopes_compact_below());
        let body_me = me.clone();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(tok::bg_panel())
            .child(
                canvas(
                    move |b, _, cx| {
                        // measured from the layout: when the width crosses the threshold (or is
                        // first known), the panel draws again once with the right bar
                        let now = f32::from(b.size.width);
                        let was = width.replace(now);
                        if (was > 0.0 && was < below) != (now > 0.0 && now < below) {
                            let me = me.clone();
                            cx.defer(move |cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |_, cx| cx.notify());
                                }
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(self.scopes_bar(compact, cx))
            .child(self.scopes_options(cx))
            .child(
                div()
                    .id("ed-scopes-body")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .m_2()
                    .child(
                        canvas(
                            move |b, _, cx| {
                                // measured from the layout: drawn again once when the size is first
                                // known or changes (the graticule needs it), never at rest
                                let now = (f32::from(b.size.width), f32::from(b.size.height));
                                let was = body.replace(now);
                                if (was.0 - now.0).abs() > 0.5 || (was.1 - now.1).abs() > 0.5 {
                                    let me = body_me.clone();
                                    cx.defer(move |cx| {
                                        if let Some(me) = me.upgrade() {
                                            me.update(cx, |_, cx| cx.notify());
                                        }
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(self.scopes_scopes()),
            )
            .child(self.scopes_readout())
            .into_any_element()
    }

    /// The scope picked (a segmented control, or a menu when narrow), All four, and ⋯.
    fn scopes_bar(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let st = self.scopes_state();
        let kinds = [
            (ScopeKind::Waveform, "Waveform"),
            (ScopeKind::Parade, "Parade"),
            (ScopeKind::Vectorscope, "Vectorscope"),
            (ScopeKind::Histogram, "Histogram"),
        ];
        let current = st.settings.kind;
        let all = st.settings.all;
        let me = cx.entity().downgrade();
        let own = self.scopes_own_header();
        let chooser = if compact {
            let label = if all { "All four" } else { kinds.iter().find(|k| k.0 == current).map_or("", |k| k.1) };
            Button::new("ed-scopes-kind")
                .label(label)
                .xsmall()
                .ghost()
                .dropdown_caret(true)
                .dropdown_menu({
                    let me = me.clone();
                    move |mut menu, _, _| {
                        for (kind, name) in kinds {
                            let me = me.clone();
                            menu = menu.item(PopupMenuItem::new(name).checked(!all && kind == current).on_click(
                                move |_, _, cx| {
                                    if let Some(me) = me.upgrade() {
                                        me.update(cx, |this, cx| {
                                            this.scopes_state_mut().settings.kind = kind;
                                            this.scopes_state_mut().settings.all = false;
                                            this.scopes_changed(cx);
                                        });
                                    }
                                },
                            ));
                        }
                        let me = me.clone();
                        menu.item(PopupMenuItem::new("All four").checked(all).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| {
                                    this.scopes_state_mut().settings.all = true;
                                    this.scopes_changed(cx);
                                });
                            }
                        }))
                    }
                })
                .into_any_element()
        } else {
            let mut seg = div()
                .flex()
                .when(own, |d| d.w_full())
                .gap_0p5()
                .p_0p5()
                .rounded(px(6.))
                .bg(tok::bg_panel())
                .border_1()
                .border_color(tok::border());
            for (kind, name) in kinds {
                let on = kind == current;
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("ed-scopes-{name}")))
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(own, |d| d.flex_1())
                        .rounded(px(4.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(on, |d| {
                            d.bg(tok::bg_selected()).text_color(tok::text()).font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text())))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.scopes_state_mut().settings.kind = kind;
                            this.scopes_changed(cx);
                        })),
                );
            }
            seg.into_any_element()
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_2()
            .border_b_1()
            .border_color(tok::border())
            .child(chooser)
            .when(!own, |d| {
                d.child(div().flex_1())
                    .when(!compact, |d| d.child(self.scopes_all_button(cx)))
                    .child(self.scopes_more(me, cx))
            })
    }

    /// All four: the four scopes at once.
    fn scopes_all_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("ed-scopes-all")
            .label("All four")
            .xsmall()
            .ghost()
            .selected(self.scopes_state().settings.all)
            .tooltip("The four scopes at once")
            .on_click(cx.listener(|this, _, _, cx| {
                this.scopes_state_mut().settings.all = !this.scopes_state_mut().settings.all;
                this.scopes_changed(cx);
            }))
    }

    /// ⋯: the scale, the waveform's legal limits, and back to how it began.
    fn scopes_more(&self, me: WeakEntity<Self>, _: &mut Context<Self>) -> impl IntoElement {
        let st = self.scopes_state();
        let (percent, legal) = (st.percent, st.legal);
        Button::new("ed-scopes-more").icon(ui::icon("ellipsis")).xsmall().ghost().tooltip("Options").dropdown_menu(
            move |menu, _, _| {
                let item = |label: &'static str, on: bool, f: fn(&mut ScopesState)| {
                    let me = me.clone();
                    PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                f(this.scopes_state_mut());
                                this.scopes_changed(cx);
                            });
                        }
                    })
                };
                menu.item(item("Scale in percent (0–100)", percent, |s| s.percent = true))
                    .item(item("Scale in codes (0–255)", !percent, |s| s.percent = false))
                    .separator()
                    .item(item("Mark legal limits (Rec.709)", legal, |s| s.legal = !s.legal))
                    .separator()
                    .item(item("Reset scopes", false, |s| {
                        let link = s.link.clone();
                        *s = ScopesState {
                            link,
                            body: s.body.clone(),
                            width: s.width.clone(),
                            bar: s.bar.clone(),
                            ..ScopesState::new()
                        };
                        s.asked = None;
                    }))
            },
        )
    }

    /// A small menu of choices.
    fn scopes_choice<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        tip: &'static str,
        now: T,
        items: &'static [(&'static str, T)],
        apply: fn(&mut ScopesState, T),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let label = items.iter().find(|i| i.1 == now).map_or("", |i| i.0);
        Button::new(id).label(label).xsmall().ghost().dropdown_caret(true).tooltip(tip).dropdown_menu(
            move |mut menu, _, _| {
                for (name, v) in items {
                    let (me, v) = (me.clone(), *v);
                    menu = menu.item(PopupMenuItem::new(*name).checked(v == now).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                apply(this.scopes_state_mut(), v);
                                this.scopes_changed(cx);
                            });
                        }
                    }));
                }
                menu
            },
        )
    }

    /// The choices of the scopes shown: channels, targets, skin line, histogram, brightness.
    fn scopes_options(&self, cx: &mut Context<Self>) -> Div {
        let st = self.scopes_state();
        let s = st.settings;
        // (all four: just the brightness; each scope's choices are on its own)
        let shows = |k: ScopeKind| !s.all && s.kind == k;
        let mut row = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(tok::border());
        if shows(ScopeKind::Waveform) {
            row = row.child(self.scopes_choice(
                "ed-scopes-channels",
                "What the waveform traces",
                s.wave_rgb,
                &[("Luma", false), ("RGB overlay", true)],
                |st, v| st.settings.wave_rgb = v,
                cx,
            ));
        }
        if shows(ScopeKind::Vectorscope) {
            row = row
                .child(self.scopes_choice(
                    "ed-scopes-targets",
                    "How far out the colour targets sit",
                    st.targets_full,
                    &[("Targets 75 %", false), ("Targets 100 %", true)],
                    |st, v| st.targets_full = v,
                    cx,
                ))
                .child(
                    div()
                        .id("ed-scopes-skin")
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child("Skin line")
                        .child(ui::switch_small("ed-scopes-skin-switch", st.skin_line))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scopes_state_mut().skin_line = !this.scopes_state_mut().skin_line;
                            this.scopes_changed(cx);
                        })),
                )
                .child(ui::info(
                    "ed-scopes-skin-hint",
                    "The targets mark where pure red, yellow, green, cyan, blue and magenta land (the boxes are bars at 75 %). Skin tones of every complexion sit along the dashed line.",
                ));
        }
        if shows(ScopeKind::Histogram) {
            row = row.child(self.scopes_choice(
                "ed-scopes-hist",
                "The histogram's channels",
                s.hist_rgb,
                &[("RGB", true), ("Luma", false)],
                |st, v| st.settings.hist_rgb = v,
                cx,
            ));
            if s.hist_rgb {
                row = row.child(self.scopes_choice(
                    "ed-scopes-hist-mode",
                    "The channels overlaid, or each in a band of its own",
                    s.separate,
                    &[("Overlay", false), ("Separate", true)],
                    |st, v| st.settings.separate = v,
                    cx,
                ));
            }
        }
        if s.all || s.kind != ScopeKind::Histogram {
            row = row.child(self.scopes_brightness(cx));
        }
        row.child(ui::info(
            "ed-scopes-hint",
            "The scopes read the frame shown in the viewer, after the grade, and update when it changes.",
        ))
    }

    /// The trace's brightness: a slider, dragged or clicked along (a log scale, 0.2× to 3×).
    fn scopes_brightness(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let st = self.scopes_state();
        let bounds = st.bar.clone();
        let width = 84.0;
        let place = ((st.settings.brightness / 0.2).ln() / (3.0f32 / 0.2).ln()).clamp(0.0, 1.0);
        let set = |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
            let Some(b) = *this.scopes_state_mut().bar.borrow() else { return };
            let t = (f32::from(x - b.origin.x) / f32::from(b.size.width)).clamp(0.0, 1.0);
            this.scopes_state_mut().settings.brightness = 0.2 * (3.0f32 / 0.2).powf(t);
            this.scopes_changed(cx);
        };
        div()
            .id("ed-scopes-brightness")
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(12.))
            .text_color(tok::text_secondary())
            .child("Brightness")
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(16.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        canvas(move |b, _, _| *bounds.borrow_mut() = Some(b), |_, _, _, _| {}).absolute().size_full(),
                    )
                    .child(div().w_full().h(px(2.)).rounded_full().bg(tok::border_strong()))
                    .child(
                        div().absolute().left(px(place * (width - 10.0))).size(px(10.)).rounded_full().bg(tok::text()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.scopes_state_mut().dragging = true;
                            set(this, ev.position.x, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        if this.scopes_state_mut().dragging {
                            set(this, ev.position.x, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.scopes_state_mut().dragging = false),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.scopes_state_mut().dragging = false),
                    ),
            )
    }

    /// The scope, or the four.
    fn scopes_scopes(&self) -> Div {
        let st = self.scopes_state();
        let (w, h) = st.body.get();
        let s = st.settings;
        let empty = st.images.is_empty();
        let waiting = |inner: Div| {
            if !empty {
                return inner;
            }
            // (the graticule shows at once; the wait is said over it)
            div().relative().size_full().child(inner).child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("Waiting for a frame"),
            )
        };
        if empty && (!self.scopes_have_frames() || w <= 0.0 || h <= 0.0) {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(tok::text_tertiary())
                .child(if self.scopes_have_frames() { "Waiting for a frame" } else { "No project open" });
        }
        if s.all {
            let (cw, ch) = (((w - 8.0) / 2.0).max(1.0), ((h - 8.0) / 2.0).max(1.0));
            let cell = |k: ScopeKind| {
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.scope_view(k, cw, ch))
            };
            return waiting(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .gap_2()
                            .child(cell(ScopeKind::Waveform))
                            .child(cell(ScopeKind::Parade)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .gap_2()
                            .child(cell(ScopeKind::Vectorscope))
                            .child(cell(ScopeKind::Histogram)),
                    ),
            );
        }
        waiting(div().size_full().flex().items_center().justify_center().child(self.scope_view(
            s.kind,
            w.max(1.0),
            h.max(1.0),
        )))
    }

    /// One scope's picture in a box of at most `w`×`h` (a vectorscope square), with its graticule.
    fn scope_view(&self, kind: ScopeKind, w: f32, h: f32) -> Div {
        let st = self.scopes_state();
        let (w, h) = if kind == ScopeKind::Vectorscope { (w.min(h), w.min(h)) } else { (w, h) };
        let mut view = div()
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .rounded(px(4.))
            .border_1()
            .border_color(tok::border());
        if let Some((_, image)) = st.images.iter().find(|(k, _)| *k == kind) {
            view =
                view.child(img(ImageSource::Render(image.clone())).absolute().size_full().object_fit(ObjectFit::Fill));
        }
        let legal = st.legal && matches!(kind, ScopeKind::Waveform | ScopeKind::Parade);
        view = view.child(self.graticule(kind, legal));
        let label = |text: String, top: f32, colour: Hsla| {
            div()
                .absolute()
                .left(px(3.))
                .top(relative(top))
                .mt(px(-6.))
                .font_family(ui::MONO)
                .text_size(px(9.))
                .text_color(colour)
                .child(text)
        };
        match kind {
            ScopeKind::Waveform | ScopeKind::Parade => {
                let marks: [(f32, &str, &str); 5] =
                    [(1.0, "100", "255"), (0.75, "75", "192"), (0.5, "50", "128"), (0.25, "25", "64"), (0.0, "0", "0")];
                for (level, pct, code) in marks {
                    let text = if st.percent { pct } else { code };
                    // (the ends sit a little inside)
                    let top = (1.0 - level).clamp(0.04, 0.96);
                    view = view.child(label(text.to_string(), top, tok::text_tertiary()));
                }
                if kind == ScopeKind::Parade {
                    for (i, n) in ["R", "G", "B"].into_iter().enumerate() {
                        view = view.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .left(relative((i as f32 + 0.5) / 3.0))
                                .font_family(ui::MONO)
                                .text_size(px(10.))
                                .text_color(channel(i))
                                .child(n),
                        );
                    }
                }
            }
            ScopeKind::Vectorscope => {
                let amp = if st.targets_full { 1.0 } else { 0.75 };
                for (name, c) in TARGETS {
                    let (x, y) = chroma_at(c[0] * amp, c[1] * amp, c[2] * amp);
                    let colour: Hsla =
                        rgb(((c[0] * 255.0) as u32) << 16 | ((c[1] * 255.0) as u32) << 8 | (c[2] * 255.0) as u32)
                            .into();
                    view = view.child(
                        div()
                            .absolute()
                            .left(relative(x))
                            .top(relative(y))
                            .ml(px(-8.))
                            .mt(px(-8.))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(colour.opacity(0.85))
                            .font_family(ui::MONO)
                            .text_size(px(8.))
                            .text_color(colour.opacity(0.85))
                            .child(name),
                    );
                }
            }
            ScopeKind::Histogram => {}
        }
        view
    }

    /// The lines behind the trace: levels, the vectorscope's ring and axes and skin line, the
    /// histogram's quarters.
    fn graticule(&self, kind: ScopeKind, legal: bool) -> AnyElement {
        let skin = self.scopes_state().skin_line;
        let line = tok::border_strong().opacity(0.55);
        let warn = tok::warn().opacity(0.45);
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                match kind {
                    ScopeKind::Waveform | ScopeKind::Parade => {
                        let levels: Vec<_> = [0.0, 0.25, 0.5, 0.75, 1.0]
                            .iter()
                            .map(|l: &f32| ((0.0, 1.0 - l), (1.0, 1.0 - l)))
                            .collect();
                        stroke(window, b, &levels, line);
                        if kind == ScopeKind::Parade {
                            stroke(
                                window,
                                b,
                                &[((1.0 / 3.0, 0.0), (1.0 / 3.0, 1.0)), ((2.0 / 3.0, 0.0), (2.0 / 3.0, 1.0))],
                                line,
                            );
                        }
                        if legal {
                            // 16 and 235 of 255
                            let (lo, hi) = (1.0 - 16.0 / 255.0, 1.0 - 235.0 / 255.0);
                            stroke(window, b, &[((0.0, lo), (1.0, lo)), ((0.0, hi), (1.0, hi))], warn);
                        }
                    }
                    ScopeKind::Vectorscope => {
                        stroke(window, b, &[((0.0, 0.5), (1.0, 0.5)), ((0.5, 0.0), (0.5, 1.0))], line);
                        // a ring half way out, and the skin line (123° from +Cb, towards red and yellow)
                        let mut ring = PathBuilder::stroke(px(1.));
                        let steps = 48;
                        for i in 0..=steps {
                            let a = i as f32 / steps as f32 * std::f32::consts::TAU;
                            let p = point(px(x0 + w * (0.5 + 0.25 * a.cos())), px(y0 + h * (0.5 - 0.25 * a.sin())));
                            if i == 0 { ring.move_to(p) } else { ring.line_to(p) }
                        }
                        if let Ok(path) = ring.build() {
                            window.paint_path(path, line);
                        }
                        if skin {
                            let a = 123.0f32.to_radians();
                            let mut dashes = Vec::new();
                            for i in 0..10 {
                                let (r0, r1) = (0.04 + i as f32 * 0.046, 0.04 + i as f32 * 0.046 + 0.026);
                                dashes.push((
                                    (0.5 + r0 * a.cos(), 0.5 - r0 * a.sin()),
                                    (0.5 + r1 * a.cos(), 0.5 - r1 * a.sin()),
                                ));
                            }
                            stroke(window, b, &dashes, rgb(0xE8B98A).into());
                        }
                    }
                    ScopeKind::Histogram => {
                        let quarters: Vec<_> = [0.25f32, 0.5, 0.75].iter().map(|x| ((*x, 0.0), (*x, 1.0))).collect();
                        stroke(window, b, &quarters, line);
                    }
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// The lowest and highest code of each channel, and the clipped highlights.
    fn scopes_readout(&self) -> Div {
        let st = self.scopes_state();
        let value = |v: u8| if st.percent { format!("{:.0}", v as f32 * 100.0 / 255.0) } else { v.to_string() };
        let row = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .min_h(px(28.))
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(tok::border())
            .font_family(ui::MONO)
            .text_size(px(11.))
            .text_color(tok::text_secondary());
        let Some(s) = st.stats else { return row };
        let mut row = row;
        for (i, name) in ["R", "G", "B", "Y"].into_iter().enumerate() {
            row = row.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().text_color(if i < 3 { channel(i) } else { tok::text_tertiary() }).child(name))
                    .child(format!("{}–{}", value(s.min[i]), value(s.max[i]))),
            );
        }
        row.child(div().flex_1()).when(s.clipping >= 0.002, |d| {
            d.child(div().text_color(tok::warn()).child(format!("Clipping {:.1} %", s.clipping * 100.0)))
        })
    }
}

impl ScopesHost for EditSession {
    fn scopes_state(&self) -> &ScopesState {
        &self.scopes
    }

    fn scopes_state_mut(&mut self) -> &mut ScopesState {
        &mut self.scopes
    }

    fn scopes_have_frames(&self) -> bool {
        self.project.is_some()
    }

    fn scopes_asked(&mut self, _: &mut Context<Self>) {
        // (at rest the frame is drawn again for the new scopes)
        if self.playing.is_none() && self.project.is_some() {
            self.request(self.playhead);
        }
    }
}

impl EditSession {
    /// The panel is the tab shown (or isn't): the measuring runs only while it is.
    pub(super) fn scopes_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.scopes_deactivate(cx);
        }
    }

    pub(super) fn scopes_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.scopes_pane_of(cx)
    }

    /// The viewer's False colour on or off (the frame drawn again).
    pub(super) fn set_false_colour(&mut self, on: bool, cx: &mut Context<Self>) {
        self.scopes.link.set_false_colour(on);
        if self.playing.is_none() {
            self.request(self.playhead);
        }
        cx.notify();
    }
}

/// Lines (from and to as fractions of `b`) painted in `colour`.
type Line = ((f32, f32), (f32, f32));

fn stroke(window: &mut Window, b: Bounds<Pixels>, lines: &[Line], colour: Hsla) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let mut path = PathBuilder::stroke(px(1.));
    for ((ax, ay), (bx, by)) in lines {
        path.move_to(point(px(x0 + ax * w), px(y0 + ay * h)));
        path.line_to(point(px(x0 + bx * w), px(y0 + by * h)));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, colour);
    }
}
