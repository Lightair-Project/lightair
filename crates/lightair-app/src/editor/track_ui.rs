//! Tracks you can pick, rename and colour (canvas board "Tracks"). A click on a track's header
//! picks it (⇧ or ⌘ adds or takes away): its header lighter, its colour edge thicker, its lane
//! washed faintly in its colour, its name bold; the Inspector shows the Track Inspector. A click
//! on a clip picks the clip and the tracks go back. Double-click a name to rename it (Enter keeps
//! it, Esc goes back). A track's colour is from Live's strip palette (one list for both): it runs
//! down its header's edge and its clips' header bars (their bodies keep their kind's), and the
//! Mixer's strip shares it.

use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use lightair_render::sequence::BlendMode;

use super::looks::label;
use super::*;

/// What a track menu item does to the Editor.
type MenuAction = dyn Fn(&mut EditSession, &mut Window, &mut Context<EditSession>);

/// A track's name being typed.
pub struct TrackRename {
    pub track: Id,
    pub input: Entity<InputState>,
    _events: Subscription,
}

/// Each kind's colours, in order, for tracks that haven't been given one (as the board's).
const VIDEO_DEFAULTS: [u32; 4] = [0x8E4EC6, 0xFFB224, 0x3E63DD, 0xD6409F];
const SOUND_DEFAULTS: [u32; 4] = [0x0090FF, 0x30A46C, 0x12A594, 0xF76B15];

/// Track `ti`'s colour: its own, else its kind's by its place among them.
pub(super) fn track_colour(seq: &lightair_render::sequence::Sequence, ti: usize) -> u32 {
    let Some(t) = seq.tracks.get(ti) else { return VIDEO_DEFAULTS[0] };
    if let Some(c) = t.colour {
        return c;
    }
    let n = seq.tracks[..ti].iter().filter(|o| o.kind == t.kind).count();
    match t.kind {
        TrackKind::Video => VIDEO_DEFAULTS[n % VIDEO_DEFAULTS.len()],
        TrackKind::Audio => SOUND_DEFAULTS[n % SOUND_DEFAULTS.len()],
    }
}

impl EditSession {
    /// Track `id` is picked.
    pub(super) fn track_picked(&self, id: Id) -> bool {
        self.picked_tracks.contains(&id)
    }

    /// A click on a track's header: it alone, or (`add`, ⇧ or ⌘) added or taken away. The clips
    /// go back.
    pub(super) fn pick_track(&mut self, id: Id, add: bool, cx: &mut Context<Self>) {
        self.pick_only(None);
        if add {
            if let Some(i) = self.picked_tracks.iter().position(|t| *t == id) {
                self.picked_tracks.remove(i);
            } else {
                self.picked_tracks.push(id);
            }
        } else {
            self.picked_tracks = vec![id];
        }
        cx.notify();
    }

    /// The name field opened on track `ti`.
    pub(super) fn start_track_rename(&mut self, ti: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let Some(track) = seq.tracks.get(ti) else { return };
        let (id, name) = (track.id, docked::track_name(seq, ti));
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        let events = cx.subscribe_in(&input, window, move |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.end_track_rename(true, cx),
            _ => {}
        });
        self.track_rename = Some(TrackRename { track: id, input, _events: events });
        cx.notify();
    }

    /// The name field closed: what was typed kept (`keep`), or the name as it was (Esc).
    pub(super) fn end_track_rename(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(r) = self.track_rename.take() else { return };
        if keep {
            let typed = r.input.read(cx).value().trim().to_string();
            let id = r.track;
            self.change(
                |s| {
                    if let Some(t) = s.tracks.iter_mut().find(|t| t.id == id) {
                        t.name = (!typed.is_empty()).then_some(typed);
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The name field, if track `id`'s name is being typed.
    pub(super) fn track_name_field(&self, id: Id, cx: &mut Context<Self>) -> Option<AnyElement> {
        let r = self.track_rename.as_ref().filter(|r| r.track == id)?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                // Esc: the name as it was (before the field takes the key)
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.end_track_rename(false, cx);
                    }
                }))
                .child(TextInput::new(&r.input).xsmall())
                .into_any_element(),
        )
    }

    pub(super) fn set_track_colour(&mut self, ti: usize, colour: Option<u32>, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(t) = s.tracks.get_mut(ti) {
                    t.colour = colour;
                }
            },
            cx,
        );
    }

    /// A copy of track `ti` (its clips, settings and effects; new ids, its clips unlinked),
    /// right under it.
    pub(super) fn duplicate_track(&mut self, ti: usize, cx: &mut Context<Self>) {
        self.change(
            |s| {
                let Some(t) = s.tracks.get(ti) else { return };
                let mut copy = t.clone();
                copy.id = Id::new();
                copy.name = t.name.as_ref().map(|n| format!("{n} copy"));
                for c in &mut copy.clips {
                    c.id = Id::new();
                    c.link = None;
                }
                s.tracks.insert(ti + 1, copy);
            },
            cx,
        );
    }

    /// A new empty track of `kind` above (`below` false) or below track `ti`, kept among its
    /// kind (pictures above sound).
    pub(super) fn add_track_by(&mut self, ti: usize, kind: TrackKind, below: bool, cx: &mut Context<Self>) {
        self.change(
            |s| {
                let at = (ti + below as usize).min(s.tracks.len());
                let first_sound = s.tracks.iter().position(|t| t.kind == TrackKind::Audio).unwrap_or(s.tracks.len());
                let at = match kind {
                    TrackKind::Video => at.min(first_sound),
                    TrackKind::Audio => at.max(first_sound),
                };
                s.tracks.insert(at, lightair_render::sequence::Track::empty(kind));
            },
            cx,
        );
    }

    /// The Track Inspector: the picked track's name, colour, (pictures) blend and opacity, and
    /// its effects. None unless a track is picked and no clip is.
    pub(super) fn track_inspector(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Div)> {
        if self.selected.is_some() {
            return None;
        }
        let seq = self.seq()?;
        let id = *self.picked_tracks.last()?;
        let ti = seq.tracks.iter().position(|t| t.id == id)?;
        let track = &seq.tracks[ti];
        let video = track.kind == TrackKind::Video;
        let name = docked::track_name(seq, ti);
        let n = track.clips.len();
        let what = format!(
            "{} · {n} clip{}{}",
            if video { "Video track" } else { "Sound track" },
            if n == 1 { "" } else { "s" },
            if self.picked_tracks.len() > 1 {
                format!(" · {} tracks picked", self.picked_tracks.len())
            } else {
                String::new()
            }
        );
        let head = self.inspector_head(if video { "film" } else { "audio-lines" }, name.clone(), what);
        let mut body = div().flex().flex_col().gap_2().px_3().pb_4();
        let row = |title: &'static str, d: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(26.))
                .child(div().w(px(64.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(title))
                .child(div().flex_1().min_w_0().child(d))
        };
        // its name: typed in place (double-click, or a click here)
        let name_el = match self.track_name_field(id, cx) {
            Some(field) => field,
            None => div()
                .id("ed-ti-name")
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .bg(tok::bg_raised())
                .cursor_text()
                .text_size(px(12.))
                .text_color(tok::text())
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| this.start_track_rename(ti, window, cx)))
                .into_any_element(),
        };
        body = body.child(row("Name", name_el));
        // its colour: Live's strip palette
        let current = track_colour(seq, ti);
        let mut swatches = div().flex().flex_wrap().items_center().gap_1p5();
        for (k, &(cname, c)) in crate::mixer::STRIP_COLOURS.iter().enumerate() {
            let on = current == c;
            swatches = swatches.child(
                div()
                    .id(("ed-ti-colour", k))
                    .size(px(18.))
                    .rounded_full()
                    .bg(rgb(c))
                    .border_2()
                    .border_color(if on { tok::text() } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(cname).build(w, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_track_colour(ti, Some(c), cx))),
            );
        }
        body = body.child(row("Colour", swatches.into_any_element()));
        if video {
            let me = cx.entity().downgrade();
            let blend = track.blend;
            let blends = Button::new("ed-ti-blend")
                .label(blend.name())
                .small()
                .outline()
                .w_full()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (bname, b) in BlendMode::ALL {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(bname).checked(b == blend).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.change(
                                    |s| {
                                        if let Some(t) = s.tracks.get_mut(ti) {
                                            t.blend = b
                                        }
                                    },
                                    cx,
                                )
                            });
                        }));
                    }
                    menu
                });
            body = body.child(row("Blend", blends.into_any_element()));
            let opacity = track.opacity.unwrap_or(1.0) * 100.0;
            body = body.child(self.number(
                "ed-ti-opacity".into(),
                "Opacity",
                opacity,
                format!("{opacity:.0} %"),
                1.0 / 3.0,
                1.0,
                Some(100.0),
                std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                    let v = (v / 100.0).clamp(0.0, 1.0);
                    this.change(
                        |s| {
                            if let Some(t) = s.tracks.get_mut(ti) {
                                t.opacity = (v < 0.999).then_some(v);
                            }
                        },
                        cx,
                    )
                }),
                cx,
            ));
            // its effects: on every clip of the track, after each clip's own
            body = body.child(div().pt_2().child(label("EFFECTS · ON EVERY CLIP OF THE TRACK, AFTER EACH CLIP’S OWN")));
            for (k, e) in track.effects.iter().enumerate() {
                let fx_name = lightair_model::catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string());
                let on = e.on;
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(26.))
                        .px_2()
                        .rounded(px(5.))
                        .bg(tok::bg_raised())
                        .child(
                            div()
                                .id(("ed-ti-fx-on", k))
                                .size(px(10.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if on { tok::ok() } else { tok::bg_selected() })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(
                                        |s| {
                                            if let Some(x) = s.tracks.get_mut(ti).and_then(|t| t.effects.get_mut(k)) {
                                                x.on = !x.on
                                            }
                                        },
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if on { tok::text() } else { tok::text_tertiary() })
                                .child(fx_name),
                        )
                        .child(ui::icon_button(("ed-ti-fx-x", k), "x", tok::text_secondary()).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.change(
                                    |s| {
                                        if let Some(t) = s.tracks.get_mut(ti)
                                            && k < t.effects.len()
                                        {
                                            t.effects.remove(k);
                                        }
                                    },
                                    cx,
                                )
                            },
                        ))),
                );
            }
            body = body.child(self.add_fx_button(super::fx_inspector::FxTarget::Track(id), cx));
            if self.fx.add.as_ref().is_some_and(|a| a.target == super::fx_inspector::FxTarget::Track(id)) {
                body = body.child(self.fx_catalogue(cx));
            }
        } else {
            // the Mixer's own strip for it (the same code: changing either changes both)
            let (panel, overlay) = {
                let mut slot = self.track_strip.borrow_mut();
                if slot.as_ref().is_none_or(|(t, _, _)| *t != id) {
                    let doc = crate::mixer::MixerDoc::Editor(cx.entity().downgrade());
                    let panel = cx.new(|cx| crate::mixer::MixerPanel::new(doc, Default::default(), cx).only(id));
                    let overlay = crate::mixer::MeterOverlay::of(&panel, cx);
                    *slot = Some((id, panel, overlay));
                }
                let (_, p, o) = slot.clone().expect("just made");
                (p, o)
            };
            body = body.child(div().pt_2().child(label("STRIP (THE SAME AS THE MIXER’S)"))).child(
                div()
                    .relative()
                    .h(px(420.))
                    .flex()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(tok::border())
                    .child(panel)
                    .child(div().absolute().inset_0().child(overlay)),
            );
        }
        Some((head, body))
    }

    /// Track `ti`'s header menu's track items: rename, colour, duplicate, add above and below.
    pub(super) fn track_menu_items(
        menu: gpui_kit::component::menu::PopupMenu,
        ed: &WeakEntity<EditSession>,
        ti: usize,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<gpui_kit::component::menu::PopupMenu>,
    ) -> gpui_kit::component::menu::PopupMenu {
        let run = |f: Box<MenuAction>| {
            let ed = ed.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                if let Some(e) = ed.upgrade() {
                    e.update(cx, |e, cx| f(e, window, cx));
                }
            }
        };
        let kind_name = if kind == TrackKind::Video { "video" } else { "sound" };
        let ed2 = ed.clone();
        menu.item(
            PopupMenuItem::new("Rename")
                .icon(ui::icon("pencil"))
                .on_click(run(Box::new(move |e, w, cx| e.start_track_rename(ti, w, cx)))),
        )
        .submenu_with_icon(Some(ui::icon("palette")), "Colour", window, cx, move |mut sub, _, _| {
            for &(name, c) in crate::mixer::STRIP_COLOURS {
                let ed = ed2.clone();
                sub = sub.item(
                    PopupMenuItem::element(move |_, _| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(11.)).rounded_full().bg(rgb(c)))
                            .child(name)
                    })
                    .on_click(move |_, _, cx| {
                        if let Some(e) = ed.upgrade() {
                            e.update(cx, |e, cx| e.set_track_colour(ti, Some(c), cx));
                        }
                    }),
                );
            }
            sub
        })
        .item(
            PopupMenuItem::new("Duplicate track")
                .icon(ui::icon("copy"))
                .on_click(run(Box::new(move |e, _, cx| e.duplicate_track(ti, cx)))),
        )
        .item(
            PopupMenuItem::new(format!("Add {kind_name} track above"))
                .icon(ui::icon("arrow-up-to-line"))
                .on_click(run(Box::new(move |e, _, cx| e.add_track_by(ti, kind, false, cx)))),
        )
        .item(
            PopupMenuItem::new(format!("Add {kind_name} track below"))
                .icon(ui::icon("arrow-down-to-line"))
                .on_click(run(Box::new(move |e, _, cx| e.add_track_by(ti, kind, true, cx)))),
        )
    }
}

// ---------------------------------------------------------------------------------------------
// reordering by the header's ⋮⋮

/// Where a track being moved is, as the drag left it: the pointer's height in the tracks'
/// own coordinates, and how far under its row's top it was grabbed.
#[derive(Default)]
pub struct TrackMove {
    pub y: std::cell::Cell<f32>,
    /// Each row's eased shift as the others make room.
    pub shifts: std::cell::RefCell<crate::ui::motion::EasedMap<Id>>,
}

/// How the rows sit while track `from` is moved: each row's shift, where the white line is,
/// where the lifted header is, and the slot it would go to.
pub(super) struct MoveLayout {
    pub from: usize,
    pub to: usize,
    pub shifts: Vec<f32>,
    pub line_y: f32,
    pub lifted_y: f32,
}

impl EditSession {
    /// The pointer's height in the tracks' coordinates.
    fn tracks_y(&self, pos: Point<Pixels>) -> f32 {
        let top = self.timeline_bounds.borrow().map_or(0.0, |b| f32::from(b.origin.y));
        f32::from(pos.y) - top - self.tracks_top() + self.scroll_y()
    }

    /// A press on track `ti`'s ⋮⋮: its move begins.
    pub(super) fn begin_track_move(&mut self, ti: usize, pos: Point<Pixels>, row_top: f32, cx: &mut Context<Self>) {
        let y = self.tracks_y(pos);
        self.track_move.y.set(y);
        self.begin_drag(Drag::TrackMove { from: ti, grab: y - row_top });
        cx.notify();
    }

    pub(super) fn track_move_to(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.track_move.y.set(self.tracks_y(pos));
        cx.notify();
    }

    /// The rows as they sit while a track is moved (None when none is).
    pub(super) fn move_layout(&self) -> Option<MoveLayout> {
        let Some(Drag::TrackMove { from, grab }) = self.drag else { return None };
        let seq = self.seq()?;
        let hs: Vec<f32> = seq.tracks.iter().map(|t| self.row_h(t)).collect();
        let moving = seq.tracks.get(from)?;
        let hf = hs[from];
        let lifted_y = self.track_move.y.get() - grab;
        let centre = lifted_y + hf / 2.0;
        // the others in order, and where each one's middle is with the moved one taken out
        let others: Vec<usize> = (0..hs.len()).filter(|i| *i != from).collect();
        let (mut top, mut to) = (0.0, 0);
        for &i in &others {
            if top + hs[i] / 2.0 < centre {
                to += 1;
            }
            top += hs[i];
        }
        // pictures stay above sound
        let videos = others.iter().filter(|i| seq.tracks[**i].kind == TrackKind::Video).count();
        to = match moving.kind {
            TrackKind::Video => to.min(videos),
            TrackKind::Audio => to.max(videos),
        };
        let mut order = others.clone();
        order.insert(to, from);
        let old_tops: Vec<f32> = hs
            .iter()
            .scan(0.0, |y, h| {
                let t = *y;
                *y += h;
                Some(t)
            })
            .collect();
        let mut shifts = vec![0.0; hs.len()];
        let mut y = 0.0;
        let mut line_y = 0.0;
        for &i in &order {
            if i == from {
                line_y = y;
            } else {
                shifts[i] = y - old_tops[i];
            }
            y += hs[i];
        }
        Some(MoveLayout { from, to, shifts, line_y, lifted_y })
    }

    /// Row `ti`'s shift now (easing toward where the move puts it), and whether any row is still
    /// easing.
    pub(super) fn row_shift(&self, ti: usize, id: Id, layout: Option<&MoveLayout>) -> (f32, bool) {
        let now = std::time::Instant::now();
        let mut shifts = self.track_move.shifts.borrow_mut();
        let target = layout.map_or(0.0, |l| l.shifts.get(ti).copied().unwrap_or(0.0));
        if layout.is_none() {
            shifts.jump(id, 0.0);
            return (0.0, false);
        }
        let v = shifts.toward(id, target, now);
        (v, shifts.moving(now))
    }

    /// The move let go: the track in its new place (one step to undo).
    pub(super) fn end_track_move(&mut self, from: usize, cx: &mut Context<Self>) {
        let to = self.move_layout().map(|l| l.to);
        self.drag = None;
        self.drag_before = None;
        self.track_move.shifts.borrow_mut().clear();
        if let Some(to) = to.filter(|to| *to != from) {
            self.change(
                |s| {
                    if from < s.tracks.len() {
                        let t = s.tracks.remove(from);
                        let at = to.min(s.tracks.len());
                        s.tracks.insert(at, t);
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The moved track's header, lifted over the rows where the pointer has it, and the white
    /// line where it will go.
    pub(super) fn track_move_overlay(&self, layout: &MoveLayout) -> Vec<AnyElement> {
        let Some(seq) = self.seq() else { return Vec::new() };
        let Some(t) = seq.tracks.get(layout.from) else { return Vec::new() };
        let h = self.row_h(t).min(48.0);
        let colour = track_colour(seq, layout.from);
        vec![
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(layout.line_y - 1.0))
                .h(px(2.0))
                .bg(rgb(0xFFFFFF))
                .into_any_element(),
            div()
                .absolute()
                .left(px(4.0))
                .top(px(layout.lifted_y))
                .w(px(HEADER_W - 8.0))
                .h(px(h))
                .flex()
                .items_center()
                .gap_1p5()
                .pl(px(10.0))
                .rounded(px(6.0))
                .bg(tok::bg_raised())
                .border_1()
                .border_color(tok::border())
                .shadow_lg()
                .overflow_hidden()
                .child(div().absolute().left_0().top_0().bottom_0().w(px(5.0)).bg(rgb(colour)))
                .child(ui::icon("grip-vertical").size(px(12.)).text_color(tok::text_tertiary()))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(tok::text())
                        .child(docked::track_name(seq, layout.from)),
                )
                .into_any_element(),
        ]
    }
}

/// Track `id`'s lane wash as it eases in when picked and out when not (`colour` at up to 0x14
/// alpha), and whether it's still easing.
pub(super) fn track_wash(id: Id, colour: u32, picked: bool) -> (Option<Rgba>, bool) {
    let now = std::time::Instant::now();
    let key = ElementId::Name(format!("ed-track-wash-{id}").into());
    let e = crate::ui::motion::remembered(&key, if picked { 1.0 } else { 0.0 }, now);
    let a = (e.value(now) * 20.0).round() as u32;
    ((a > 0).then(|| rgba((colour << 8) | a)), e.moving(now))
}
