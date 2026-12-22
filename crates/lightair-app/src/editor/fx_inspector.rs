//! Effects in the Inspector (canvas board "Effects in the Inspector"): a clip's Effects tab, in
//! place of the Effects panel. At its top, the colour looks (None, Warm, Cool, Mono, Vivid); then
//! the clip's effects as rows, in the order they run: ⋮⋮ to reorder, a dot to switch one off, ›
//! for its settings in place, ⋯ to duplicate, copy, move to its track or remove. "+ Effect" opens
//! the catalogue (search, kinds, drawn tiles; a tile hovered shows on the picked clip). A note
//! names the track's effects and opens the track. Several clips picked: the effects they share,
//! and those on only some with Add to all. ⌥⌘C and ⌥⌘V copy and paste a clip's effects.
//!
//! Every video clip can use every effect: what was only a camera's (Background) and the Video
//! and Adjust tabs' own sections (Stabilise, Colour wheels, keys) are in the catalogue as
//! effects, and Track motion starts from it. They stay the clip's own fields (`background`,
//! `stabilise`, `grade`, `key`), drawn where they always were, so a project made before looks
//! the same with nothing converted; their rows run first, in that order.

use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use lightair_model::catalog::{self, Category};
use lightair_render::sequence::{CamBackground, Clip, ClipEffect, Filter, Keyer};
use lightair_render::thumbs;

use super::grids::Look;
use super::looks::label;
use super::*;

/// The clip's own processing, offered as effects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    Background,
    Stabilise,
    Wheels,
    Key,
    TrackMotion,
}

impl Builtin {
    pub const ALL: [Builtin; 5] =
        [Builtin::Background, Builtin::Stabilise, Builtin::Wheels, Builtin::Key, Builtin::TrackMotion];

    fn name(self) -> &'static str {
        match self {
            Builtin::Background => "Background",
            Builtin::Stabilise => "Stabilise",
            Builtin::Wheels => "Colour wheels",
            Builtin::Key => "Chroma key",
            Builtin::TrackMotion => "Track motion",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Builtin::Background => "user-round",
            Builtin::Stabilise => "move",
            Builtin::Wheels => "palette",
            Builtin::Key => "pipette",
            Builtin::TrackMotion => "crosshair",
        }
    }

    fn chip(self) -> &'static str {
        match self {
            Builtin::Wheels => "Colour",
            Builtin::Key => "Key",
            _ => "Camera",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Builtin::Background => "Blur, remove or replace what's behind the person, as Live does.",
            Builtin::Stabilise => "Takes camera shake out.",
            Builtin::Wheels => "Lift, gamma and gain wheels, curves, a LUT, sharpen and denoise.",
            Builtin::Key => "Keys out a colour (or brightness) so what's below shows through.",
            Builtin::TrackMotion => "Follows something as it moves, for other clips to stick to.",
        }
    }

    /// It's on `c` (Track motion is a task, never a row).
    fn on_clip(self, c: &Clip) -> bool {
        match self {
            Builtin::Background => c.background.is_some(),
            Builtin::Stabilise => c.stabilise.is_some(),
            Builtin::Wheels => c.grade.is_some(),
            Builtin::Key => c.key.is_some(),
            Builtin::TrackMotion => false,
        }
    }
}

/// What a row's ⋯ menu item does.
type RowAction = dyn Fn(&mut EditSession, &mut Context<EditSession>);

/// One row of a clip's effects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FxRow {
    Builtin(Builtin),
    Effect(Id),
}

/// What the catalogue adds to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FxTarget {
    Clip(Id),
    Track(Id),
}

/// The open catalogue.
pub struct FxAdd {
    pub target: FxTarget,
    pub input: Entity<InputState>,
    pub chip: &'static str,
    _events: Subscription,
}

/// A clip's effects, copied (⌥⌘C) to paste on others (⌥⌘V).
#[derive(Clone)]
pub struct FxCopy {
    effects: Vec<ClipEffect>,
    background: Option<CamBackground>,
    stabilise: bool,
    grade: Option<lightair_render::grade::Grade>,
    key: Option<Keyer>,
    filter: Filter,
    /// Each effect's keyed settings, in the effects' order.
    fx_keys: Vec<FxKeys>,
    /// The grade's and the key's keys ("grade.…", "key.…"), when those were copied.
    keys: FxKeys,
}

/// Keyed settings: each property's name (an effect's setting, or the whole property) and its keys.
type FxKeys = Vec<(String, Vec<lightair_render::keys::Key>)>;

/// An effect's keyed settings on a clip ("fx.<id>.<setting>"), by setting.
fn fx_keys(c: &Clip, id: Id) -> FxKeys {
    let prefix = format!("fx.{id}.");
    c.anim.iter().filter_map(|(p, k)| p.strip_prefix(&prefix).map(|s| (s.to_string(), k.clone()))).collect()
}

/// Keyed settings put on a clip's effect `id`.
fn put_fx_keys(c: &mut Clip, id: Id, keys: &FxKeys) {
    for (setting, k) in keys {
        c.anim.insert(format!("fx.{id}.{setting}"), k.clone());
    }
}

/// The Inspector's effects state: the row open, the catalogue, what's copied, what's previewed.
#[derive(Default)]
pub struct FxState {
    pub open: Option<FxRow>,
    pub add: Option<FxAdd>,
    pub copied: Option<FxCopy>,
    /// A catalogue tile hovered: its effect put on the picked clip for now (clip, effect).
    pub preview: Option<(Id, Id)>,
    /// Where + Effect was last drawn: its top, its height and the window's height (the catalogue
    /// opens on the side with room).
    pub button_at: std::rc::Rc<std::cell::Cell<(f32, f32, f32)>>,
    /// When a click outside last closed the catalogue (that click on + Effect mustn't reopen it).
    pub closed_at: Option<std::time::Instant>,
    /// A track effect's settings open in the Track Inspector.
    pub open_track: Option<Id>,
}

/// A row being dragged by its ⋮⋮.
pub struct FxDrag {
    pub clip: Id,
    pub from: usize,
    pub name: SharedString,
}

impl Render for FxDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_size(px(12.))
            .text_color(tok::text())
            .child(self.name.clone())
    }
}

/// The catalogue's kinds.
const CHIPS: [&str; 7] = ["All", "Colour", "Blur", "Stylise", "Distort", "Key", "Camera"];

fn chip_of(c: Category) -> &'static str {
    match c {
        Category::Colour => "Colour",
        Category::Blur => "Blur",
        Category::Distort => "Distort",
        Category::Keying => "Key",
        Category::Background | Category::Face | Category::Screen => "Camera",
        _ => "Stylise",
    }
}

/// The colour looks shown as tiles.
const LOOKS: [&str; 5] = ["None", "Warm", "Cool", "Mono", "Vivid"];

impl EditSession {
    /// The clip's Effects tab.
    pub(super) fn effects_section(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let video = self.medium(c.media).is_none_or(|m| m.kind != MediaKind::Audio);
        // several clips picked: what they share
        if let Some(card) = self.shared_fx_card(cx) {
            body = body.child(card);
        }
        // the colour looks
        body = body.child(label("LOOK")).child(self.look_tiles(c, cx));
        // the rows: the clip's own processing first (it runs first), then its effects in order
        body = body.child(div().pt_1().child(label("EFFECTS · IN THE ORDER THEY RUN")));
        let mut rows = div().flex().flex_col().gap_1();
        for b in Builtin::ALL.into_iter().filter(|b| video && b.on_clip(c)) {
            rows = rows.child(self.fx_row(c, FxRow::Builtin(b), None, cx));
        }
        for (n, e) in c.effects.iter().enumerate() {
            if Some((cid, e.id)) == self.fx.preview {
                continue;
            }
            rows = rows.child(self.fx_row(c, FxRow::Effect(e.id), Some(n), cx));
        }
        body = body.child(rows);
        body = body.child(self.add_fx_button(FxTarget::Clip(cid), cx));
        body = body.child(
            div()
                .text_size(px(11.))
                .text_color(tok::text_tertiary())
                .child("⌥⌘C copies this clip's effects; ⌥⌘V pastes them onto the picked clips."),
        );
        // its track's effects, run after its own
        if let Some((ti, t)) =
            self.seq().and_then(|s| s.tracks.iter().enumerate().find(|(_, t)| t.clips.iter().any(|x| x.id == cid)))
            && !t.effects.is_empty()
        {
            {
                let names: Vec<String> = t
                    .effects
                    .iter()
                    .map(|e| catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string()))
                    .collect();
                let tid = t.id;
                let track_name = self.seq().map(|s| docked::track_name(s, ti)).unwrap_or_default();
                body = body.child(
                    div()
                        .id("ed-fx-track-note")
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(tok::bg_app())
                        .cursor_pointer()
                        .child(ui::icon("layers").size(px(12.)).text_color(tok::text_tertiary()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .text_color(tok::text_secondary())
                                .child(format!("{track_name}'s effects run after these: {}.", names.join(", "))),
                        )
                        .child(div().text_size(px(11.5)).text_color(tok::text()).child("Open"))
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_track(tid, false, cx))),
                );
            }
        }
        body
    }

    /// The colour looks as tiles (the clip's filter; Adjust fine-tunes it).
    fn look_tiles(&self, c: &Clip, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().gap_1p5();
        for name in LOOKS {
            let Some(i) = Filter::PRESETS.iter().position(|(n, _)| *n == name) else { continue };
            let on = c.filter == Filter::PRESETS[i].1;
            let pic = thumbs::filter(&self.thumbs.dir, i);
            row = row.child(
                div()
                    .id(("ed-fx-look", i))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .cursor_pointer()
                    .child(
                        div()
                            .h(px(34.))
                            .rounded(px(6.))
                            .overflow_hidden()
                            .border_2()
                            .border_color(if on { tok::text() } else { tok::border() })
                            .bg(tok::bg_app())
                            .when(self.thumbs.ready, |d| d.child(img(pic).size_full().object_fit(ObjectFit::Cover))),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_center()
                            .text_color(if on { tok::text() } else { tok::text_secondary() })
                            .child(name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let picked = this.picked_pictures();
                        this.change(
                            |s| {
                                for id in &picked {
                                    if let Some(c) = s.clip_mut(*id) {
                                        c.filter = Filter::PRESETS[i].1;
                                    }
                                }
                            },
                            cx,
                        )
                    })),
            );
        }
        row
    }

    /// One effect row: ⋮⋮, its dot, its name, › and ⋯; its settings under it when open.
    fn fx_row(&self, c: &Clip, row: FxRow, n: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let cid = c.id;
        let (name, on, key): (String, Option<bool>, usize) = match row {
            FxRow::Builtin(b) => (
                b.name().to_string(),
                match b {
                    Builtin::Background => Some(c.background.as_ref().is_some_and(|x| x.look.on())),
                    _ => None,
                },
                1000 + b as usize,
            ),
            FxRow::Effect(id) => {
                let e = c.effects.iter().find(|e| e.id == id);
                (
                    e.and_then(|e| catalog::def(&e.kind)).map_or("Effect".into(), |d| d.name.to_string()),
                    e.map(|e| e.on),
                    n.unwrap_or(0),
                )
            }
        };
        let open = self.fx.open == Some(row);
        let me = cx.entity().downgrade();
        let more = Button::new(("ed-fx-more", key)).label("⋯").xsmall().ghost().dropdown_menu(move |mut menu, _, _| {
            let act = |f: Box<RowAction>| {
                let me = me.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = me.update(cx, |this, cx| f(this, cx));
                }
            };
            if let FxRow::Effect(id) = row {
                menu = menu
                    .item(
                        PopupMenuItem::new("Duplicate")
                            .on_click(act(Box::new(move |this, cx| this.duplicate_fx(cid, id, cx)))),
                    )
                    .item(
                        PopupMenuItem::new("Move to track")
                            .on_click(act(Box::new(move |this, cx| this.fx_to_track(cid, id, cx)))),
                    );
            }
            menu.item(
                PopupMenuItem::new("Copy effects  ⌥⌘C")
                    .on_click(act(Box::new(move |this, cx| this.copy_effects(cid, cx)))),
            )
            .separator()
            .item(PopupMenuItem::new("Remove").on_click(act(Box::new(move |this, cx| this.remove_fx(cid, row, cx)))))
        });
        let mut head = div()
            .id(("ed-fx-row", key))
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_2()
            .rounded(px(6.))
            .bg(tok::bg_raised())
            .child(match (row, n) {
                (FxRow::Effect(_), Some(from)) => div()
                    .id(("ed-fx-grip", key))
                    .cursor(CursorStyle::OpenHand)
                    .child(ui::icon("grip-vertical").size(px(12.)).text_color(tok::text_tertiary()))
                    .on_drag(FxDrag { clip: cid, from, name: name.clone().into() }, |d, _, _, cx| {
                        cx.new(|_| FxDrag { clip: d.clip, from: d.from, name: d.name.clone() })
                    })
                    .into_any_element(),
                _ => div().w(px(12.)).into_any_element(),
            })
            .child(match on {
                Some(on) => div()
                    .id(("ed-fx-dot", key))
                    .size(px(10.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if on { tok::ok() } else { tok::bg_selected() })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_fx(cid, row, cx)))
                    .into_any_element(),
                None => div().size(px(10.)).rounded_full().bg(tok::ok()).into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(if on == Some(false) { tok::text_tertiary() } else { tok::text() })
                    .child(name),
            )
            // the clip's own processing runs where the renderer draws it: before its effects
            .when(matches!(row, FxRow::Builtin(_)), |d| {
                d.child(div().flex_none().text_size(px(10.5)).text_color(tok::text_tertiary()).child("runs first"))
            })
            .child(
                div()
                    .id(("ed-fx-open", key))
                    .cursor_pointer()
                    .child(
                        ui::icon(if open { "chevron-down" } else { "chevron-right" })
                            .size(px(13.))
                            .text_color(tok::text_secondary()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fx.open = if this.fx.open == Some(row) { None } else { Some(row) };
                        cx.notify();
                    })),
            )
            .child(more);
        // a row dropped on it: moved to here
        if let Some(to) = n {
            head = head.drag_over::<FxDrag>(|s, _, _, _| s.border_t_2().border_color(rgb(0xFFFFFF))).on_drop(
                cx.listener(move |this, d: &FxDrag, _, cx| {
                    if d.clip == cid && d.from != to {
                        let from = d.from;
                        this.set_effects(
                            cid,
                            |e| {
                                if from < e.len() {
                                    let x = e.remove(from);
                                    let at = to.min(e.len());
                                    e.insert(at, x);
                                }
                            },
                            cx,
                        );
                    }
                }),
            );
        }
        let mut out = div().flex().flex_col().child(head);
        // a face look: its camera's faces being studied (once), or why they couldn't be
        // (Face blur's: every face; all of the picture is hidden until they're found)
        let blur = |e: &lightair_render::sequence::ClipEffect| e.kind == lightair_render::face_blur::KIND;
        if let FxRow::Effect(id) = row
            && let Some(e) = c.effects.iter().find(|e| e.id == id)
            && (blur(e) || super::face_study::FACE_LOOKS.contains(&e.kind.as_str()))
        {
            let (going, failed) = match blur(e) {
                true => {
                    let (going, failed) = self.blur_study_state(c.media);
                    let cant = lightair_render::face_blur::cant(c, self.medium(c.media)).map(String::from);
                    (going, cant.or(failed))
                }
                false => self.face_study_state(c.media),
            };
            let finding = if blur(e) { "Finding the faces" } else { "Finding the face" };
            if let Some(f) = going {
                out = out.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mx_2()
                        .mt_1()
                        .px_2()
                        .h(px(26.))
                        .rounded(px(6.))
                        .bg(tok::bg_app())
                        .child(div().flex_none().text_size(px(11.5)).text_color(tok::text()).child(finding))
                        .child(div().flex_1().h(px(4.)).rounded_full().bg(tok::border()).child(
                            div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(f.clamp(0.0, 1.0))),
                        ))
                        .child(
                            div()
                                .flex_none()
                                .font_family(ui::MONO)
                                .text_size(px(11.))
                                .text_color(tok::text_secondary())
                                .child(format!("{:.0}%", f * 100.0)),
                        ),
                );
            } else if let Some(why) = failed {
                out = out.child(div().mx_2().mt_1().text_size(px(11.)).text_color(tok::warn()).child(why));
            }
        }
        if open {
            let inner = div().flex().flex_col().gap_2().pl_3().py_1();
            let inner = match row {
                FxRow::Builtin(Builtin::Background) => self.camera_bg_section(c, inner, cx),
                FxRow::Builtin(Builtin::Stabilise) => self.stabilise_section(c, inner, cx),
                FxRow::Builtin(Builtin::Wheels) => self.grade_section(c, inner, cx),
                FxRow::Builtin(Builtin::Key) => self.compose_section(c, inner, cx),
                FxRow::Builtin(Builtin::TrackMotion) => inner,
                FxRow::Effect(id) => match c.effects.iter().position(|e| e.id == id) {
                    Some(k) if c.effects[k].kind == "fx.lut" => self.lut_section(c, inner, cx),
                    Some(k) => self.effect_controls(c, k, inner, cx),
                    None => inner,
                },
            };
            out = out.child(inner);
        }
        out.into_any_element()
    }

    /// "+ Effect": opens (or closes) the catalogue for `target`.
    pub(super) fn add_fx_button(&self, target: FxTarget, cx: &mut Context<Self>) -> AnyElement {
        let open = self.fx.add.as_ref().is_some_and(|a| a.target == target);
        let button = Button::new(SharedString::from(format!("ed-fx-add-{target:?}")))
            .label("+ Effect")
            .small()
            .outline()
            .w_full()
            .when(open, |b| b.ghost())
            .on_click(cx.listener(move |this, _, window, cx| this.toggle_fx_catalogue(target, window, cx)));
        // the catalogue floats under it, over the panels, or above it when there's more room
        // there; never over the button
        let (top, h, window_h) = self.fx.button_at.get();
        let (below, above) = (window_h - (top + h) - 12.0, top - 12.0);
        let down = window_h <= 0.0 || below >= 420.0 || below >= above;
        let room = if down { below } else { above };
        let popover = open.then(|| {
            div()
                .absolute()
                .when(down, |d| d.top(px(h + 4.0)))
                .when(!down, |d| d.top(px(-4.0)))
                .right_0()
                .size_0()
                .child(
                    deferred(
                        anchored()
                            .anchor(if down { Anchor::TopRight } else { Anchor::BottomRight })
                            .snap_to_window_with_margin(px(8.))
                            .child(
                                div()
                                    .occlude()
                                    .w(px(380.))
                                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                        this.end_fx_preview();
                                        this.fx.add = None;
                                        this.fx.closed_at = Some(std::time::Instant::now());
                                        cx.notify();
                                    }))
                                    .child(self.fx_catalogue((room - 120.0).clamp(140.0, 420.0), cx)),
                            ),
                    )
                    .with_priority(1),
                )
        });
        let at = self.fx.button_at.clone();
        let measure = canvas(
            move |b, window, _| {
                at.set((f32::from(b.origin.y), f32::from(b.size.height), f32::from(window.viewport_size().height)))
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div().relative().w_full().child(measure).child(button).children(popover).into_any_element()
    }

    /// Whether the selected clip can have Face blur: what has faces to find, a video or a picture.
    fn face_blur_fits(&self) -> bool {
        let c = self.selected.and_then(|c| self.seq()?.clip(c)).filter(|c| c.content.is_none());
        c.and_then(|c| self.medium(c.media)).is_some_and(lightair_render::face_blur::studyable)
    }

    fn toggle_fx_catalogue(&mut self, target: FxTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.end_fx_preview();
        if self.fx.add.as_ref().is_some_and(|a| a.target == target) {
            self.fx.add = None;
        } else if self.fx.closed_at.take().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300)) {
            // (the click that closed it, outside it, was on this button)
        } else {
            // what the catalogue shows this target: a clip also gets the built-ins, the Studio's
            // three looks and Face blur where it can have it; a track, the shader effects and the
            // colour grade
            let more = match target {
                FxTarget::Clip(_) => Builtin::ALL.len() + 3 + usize::from(self.face_blur_fits()),
                _ => 1,
            };
            let count = thumbs::effects().len() + more;
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(format!("Search {count} effects")));
            input.update(cx, |s, cx| s.focus(window, cx));
            let events = cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.fx.add = Some(FxAdd { target, input, chip: "All", _events: events });
        }
        cx.notify();
    }

    /// The catalogue: search, kinds, and the effects as drawn tiles.
    pub(super) fn fx_catalogue(&self, max_h: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(add) = self.fx.add.as_ref() else { return div().into_any_element() };
        let query = add.input.read(cx).value().trim().to_lowercase();
        let chip = add.chip;
        let target = add.target;
        let clip_target = matches!(target, FxTarget::Clip(_));
        let mut chips = div().flex().flex_wrap().gap_1();
        for (k, name) in CHIPS.into_iter().enumerate() {
            // a track takes the catalogue's shader effects only
            if !clip_target && name == "Camera" {
                continue;
            }
            chips = chips.child(
                div()
                    .id(("ed-fx-chip", k))
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(11.))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .when(name == chip, |d| d.bg(tok::text()).text_color(tok::bg_app()))
                    .when(name != chip, |d| d.bg(tok::bg_app()).text_color(tok::text_secondary()))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(a) = this.fx.add.as_mut() {
                            a.chip = name;
                        }
                        cx.notify();
                    })),
            );
        }
        let matches = |name: &str, kind_chip: &str| {
            (chip == "All" || chip == kind_chip) && (query.is_empty() || name.to_lowercase().contains(&query))
        };
        let mut grid = super::grids::cards(3);
        let mut shown = 0;
        if clip_target {
            for b in Builtin::ALL {
                if !matches(b.name(), b.chip()) {
                    continue;
                }
                shown += 1;
                let key: &'static str = match b {
                    Builtin::Background => "ed-fxc-bg",
                    Builtin::Stabilise => "ed-fxc-stab",
                    Builtin::Wheels => "ed-fxc-wheels",
                    Builtin::Key => "ed-fxc-key",
                    Builtin::TrackMotion => "ed-fxc-track",
                };
                grid = grid.child(self.glyph_card(
                    key,
                    b.name(),
                    b.hint(),
                    b.icon(),
                    false,
                    move |this, cx| this.add_builtin(b, cx),
                    cx,
                ));
            }
        }
        // the Studio's colour grade, beauty and relight (Live's: drawn alike in both; beauty and
        // relight from the camera's faces, studied once, so on clips only)
        for (kind, chip, key) in [
            (lightair_render::studio_grade::KIND, "Colour", "ed-fxc-studio-grade"),
            ("studio.beauty", "Camera", "ed-fxc-studio-beauty"),
            ("studio.light", "Camera", "ed-fxc-studio-light"),
            (lightair_render::face_blur::KIND, "Camera", "ed-fxc-face-blur"),
        ] {
            let face = kind != lightair_render::studio_grade::KIND;
            if let Some(d) = catalog::def(kind)
                && (clip_target || !face)
                && (kind != lightair_render::face_blur::KIND || self.face_blur_fits())
                && matches(d.name, chip)
            {
                shown += 1;
                grid = grid.child(self.glyph_card(
                    key,
                    d.name,
                    d.description,
                    d.icon,
                    false,
                    move |this, cx| this.add_fx(target, kind, cx),
                    cx,
                ));
            }
        }
        for d in thumbs::effects() {
            if !matches(d.name, chip_of(d.category)) {
                continue;
            }
            shown += 1;
            let kind = d.kind;
            let card = self.thumb_card(
                format!("ed-fxc-{kind}"),
                d.name,
                (vec![thumbs::effect(&self.thumbs.dir, kind)], 0),
                false,
                Some(Look::Effect(kind)),
                move |this, cx| this.add_fx(target, kind, cx),
                cx,
            );
            // hovered: shown on the picked clip
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("ed-fxh-{kind}")))
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| this.fx_preview(over.then_some(kind), cx)))
                    .child(card),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .child(TextInput::new(&add.input).small())
            .child(chips)
            .child(if shown == 0 {
                div()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("No effect by that name.")
                    .into_any_element()
            } else {
                div().id("ed-fx-cat-scroll").max_h(px(max_h)).overflow_y_scroll().child(grid).into_any_element()
            })
            .into_any_element()
    }

    /// A catalogue effect put on the target (a clip, or with the catalogue open on a clip, every
    /// picked clip).
    fn add_fx(&mut self, target: FxTarget, kind: &'static str, cx: &mut Context<Self>) {
        self.end_fx_preview();
        let settings = catalog::def(kind).map(|d| d.defaults()).unwrap_or_default();
        match target {
            FxTarget::Clip(_) => {
                let picked = self.picked_pictures();
                self.change(
                    |s| {
                        for id in &picked {
                            if let Some(c) = s.clip_mut(*id) {
                                c.effects.push(ClipEffect::new(kind, settings.clone()));
                            }
                        }
                    },
                    cx,
                );
            }
            FxTarget::Track(tid) => self.change(
                |s| {
                    if let Some(t) = s.tracks.iter_mut().find(|t| t.id == tid) {
                        t.effects.push(ClipEffect::new(kind, settings));
                    }
                },
                cx,
            ),
        }
        self.fx.add = None;
        cx.notify();
    }

    /// One of the clip's own processing steps put on the picked clips.
    fn add_builtin(&mut self, b: Builtin, cx: &mut Context<Self>) {
        self.end_fx_preview();
        self.fx.add = None;
        let picked = self.picked_pictures();
        match b {
            Builtin::Background => {
                self.change(
                    |s| {
                        for id in &picked {
                            if let Some(c) = s.clip_mut(*id) {
                                let bg = c.background.get_or_insert_with(CamBackground::default);
                                if !bg.look.on() {
                                    bg.look.mode = 1;
                                }
                            }
                        }
                    },
                    cx,
                );
                self.want_camera_studies(cx);
            }
            Builtin::Stabilise => {
                for id in picked {
                    self.set_stabilise(id, true, cx);
                }
            }
            Builtin::Wheels => self.change(
                |s| {
                    for id in &picked {
                        if let Some(c) = s.clip_mut(*id) {
                            c.grade.get_or_insert_with(Default::default);
                        }
                    }
                },
                cx,
            ),
            Builtin::Key => self.change(
                |s| {
                    for id in &picked {
                        if let Some(c) = s.clip_mut(*id) {
                            c.key.get_or_insert_with(Keyer::green);
                        }
                    }
                },
                cx,
            ),
            Builtin::TrackMotion => self.start_tracking(cx),
        }
        self.fx.open = (b != Builtin::TrackMotion).then_some(FxRow::Builtin(b));
        cx.notify();
    }

    /// A row's dot: switched off or on.
    fn toggle_fx(&mut self, clip: Id, row: FxRow, cx: &mut Context<Self>) {
        match row {
            FxRow::Effect(id) => self.set_effects(
                clip,
                |e| {
                    if let Some(x) = e.iter_mut().find(|x| x.id == id) {
                        x.on = !x.on;
                    }
                },
                cx,
            ),
            FxRow::Builtin(Builtin::Background) => {
                self.change(
                    |s| {
                        if let Some(b) = s.clip_mut(clip).and_then(|c| c.background.as_mut()) {
                            b.look.mode = if b.look.on() { 0 } else { 1 };
                        }
                    },
                    cx,
                );
                self.want_camera_studies(cx);
            }
            FxRow::Builtin(_) => {}
        }
    }

    fn remove_fx(&mut self, clip: Id, row: FxRow, cx: &mut Context<Self>) {
        if self.fx.open == Some(row) {
            self.fx.open = None;
        }
        match row {
            FxRow::Effect(id) => self.change(
                |s| {
                    if let Some(c) = s.clip_mut(clip) {
                        c.effects.retain(|e| e.id != id);
                        let prefix = format!("fx.{id}.");
                        c.anim.retain(|p, _| !p.starts_with(&prefix));
                    }
                },
                cx,
            ),
            FxRow::Builtin(Builtin::Stabilise) => self.set_stabilise(clip, false, cx),
            FxRow::Builtin(b) => self.change(
                |s| {
                    if let Some(c) = s.clip_mut(clip) {
                        match b {
                            Builtin::Background => c.background = None,
                            Builtin::Wheels => c.grade = None,
                            Builtin::Key => c.key = None,
                            _ => {}
                        }
                    }
                },
                cx,
            ),
        }
    }

    fn duplicate_fx(&mut self, clip: Id, id: Id, cx: &mut Context<Self>) {
        self.change(
            |s| {
                let Some(c) = s.clip_mut(clip) else { return };
                let Some(k) = c.effects.iter().position(|x| x.id == id) else { return };
                let mut copy = ClipEffect::new(c.effects[k].kind.clone(), c.effects[k].settings.clone());
                copy.on = c.effects[k].on;
                // its keys with it
                let keys = fx_keys(c, id);
                put_fx_keys(c, copy.id, &keys);
                c.effects.insert(k + 1, copy);
            },
            cx,
        );
    }

    /// The effect moved from the clip onto its whole track.
    fn fx_to_track(&mut self, clip: Id, id: Id, cx: &mut Context<Self>) {
        let playhead = self.playhead;
        self.change(
            |s| {
                let Some(ti) = s.tracks.iter().position(|t| t.clips.iter().any(|c| c.id == clip)) else { return };
                let Some(c) = s.clip_mut(clip) else { return };
                let Some(k) = c.effects.iter().position(|e| e.id == id) else { return };
                // a track's effects aren't keyed: it takes the settings as they are at the
                // playhead (held inside the clip), and the clip's keys for it go
                let at = playhead.clamp(c.start_ms, c.end_ms().saturating_sub(1));
                let e = c.effects_at(at).into_iter().find(|e| e.id == id).unwrap_or_else(|| c.effects[k].clone());
                c.effects.remove(k);
                let prefix = format!("fx.{id}.");
                c.anim.retain(|p, _| !p.starts_with(&prefix));
                s.tracks[ti].effects.push(e);
            },
            cx,
        );
    }

    /// A catalogue tile hovered: its effect shown on the picked clip (not a change: nothing to
    /// undo, taken off when the pointer leaves or the effect is added).
    fn fx_preview(&mut self, kind: Option<&'static str>, cx: &mut Context<Self>) {
        self.end_fx_preview();
        // the picked clip, or with a track picked, its clip under the playhead
        let on_track = || {
            let id = *self.picked_tracks.last()?;
            let t = self.seq()?.tracks.iter().find(|t| t.id == id)?;
            t.clips.iter().find(|c| c.start_ms <= self.playhead && self.playhead < c.end_ms()).map(|c| c.id)
        };
        let (Some(kind), Some(clip)) = (kind, self.selected.or_else(on_track)) else {
            cx.notify();
            return;
        };
        let settings = catalog::def(kind).map(|d| d.defaults()).unwrap_or_default();
        let e = ClipEffect::new(kind, settings);
        let id = e.id;
        if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
            c.effects.push(e);
            self.fx.preview = Some((clip, id));
            self.after_drag_change();
        }
        cx.notify();
    }

    pub(super) fn end_fx_preview(&mut self) {
        if let Some((clip, id)) = self.fx.preview.take() {
            if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
                c.effects.retain(|e| e.id != id);
            }
            self.after_drag_change();
        }
    }

    /// ⌥⌘C: the picked clip's effects (its own processing too) copied.
    pub(super) fn copy_effects(&mut self, clip: Id, cx: &mut Context<Self>) {
        let Some(c) = self.seq().and_then(|s| s.clip(clip)).cloned() else { return };
        self.fx.copied = Some(FxCopy {
            effects: c.effects.clone(),
            background: c.background.as_ref().map(|b| CamBackground { look: b.look.clone(), analysed: None }),
            stabilise: c.stabilise.is_some(),
            grade: c.grade.clone(),
            key: c.key,
            filter: c.filter,
            fx_keys: c.effects.iter().map(|e| fx_keys(&c, e.id)).collect(),
            keys: c
                .anim
                .iter()
                .filter(|(p, _)| {
                    (c.grade.is_some() && p.starts_with("grade.")) || (c.key.is_some() && p.starts_with("key."))
                })
                .map(|(p, k)| (p.clone(), k.clone()))
                .collect(),
        });
        cx.notify();
    }

    pub(super) fn copy_picked_effects(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.selected {
            self.copy_effects(c, cx);
        }
    }

    /// ⌥⌘V: what was copied put on every picked clip (added to their effects; their own
    /// processing replaced where the copy has it).
    pub(super) fn paste_effects(&mut self, cx: &mut Context<Self>) {
        let Some(copy) = self.fx.copied.clone() else { return };
        let picked = self.picked_pictures();
        if picked.is_empty() {
            return;
        }
        self.change(
            |s| {
                for id in &picked {
                    let Some(c) = s.clip_mut(*id) else { continue };
                    for (e, keys) in copy.effects.iter().zip(&copy.fx_keys) {
                        let mut x = ClipEffect::new(e.kind.clone(), e.settings.clone());
                        x.on = e.on;
                        put_fx_keys(c, x.id, keys);
                        c.effects.push(x);
                    }
                    for (p, k) in &copy.keys {
                        c.anim.insert(p.clone(), k.clone());
                    }
                    if copy.background.is_some() {
                        c.background = copy.background.clone();
                    }
                    if copy.grade.is_some() {
                        c.grade = copy.grade.clone();
                    }
                    if copy.key.is_some() {
                        c.key = copy.key;
                    }
                    c.filter = copy.filter;
                }
            },
            cx,
        );
        if copy.stabilise {
            for id in picked {
                self.set_stabilise(id, true, cx);
            }
        }
        self.want_camera_studies(cx);
    }

    /// Several clips picked: the effects on all of them, and those on only some (Add to all).
    fn shared_fx_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picked = self.picked_pictures();
        if picked.len() < 2 {
            return None;
        }
        let seq = self.seq()?;
        let clips: Vec<&Clip> = picked.iter().filter_map(|id| seq.clip(*id)).collect();
        let mut kinds: Vec<String> = Vec::new();
        for c in &clips {
            for e in &c.effects {
                if !kinds.contains(&e.kind) {
                    kinds.push(e.kind.clone());
                }
            }
        }
        let name = |k: &str| catalog::def(k).map_or(k.to_string(), |d| d.name.to_string());
        let mut card = div().flex().flex_col().gap_1().p_2().rounded(px(8.)).bg(tok::bg_app()).child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text())
                .child(format!("{} clips picked", clips.len())),
        );
        if kinds.is_empty() {
            card = card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(tok::text_secondary())
                    .child("None of them has an effect yet. + Effect adds one to all."),
            );
        }
        for (k, kind) in kinds.iter().enumerate() {
            let on_all = clips.iter().all(|c| c.effects.iter().any(|e| e.kind == *kind));
            let n = clips.iter().filter(|c| c.effects.iter().any(|e| e.kind == *kind)).count();
            let kind_owned = kind.clone();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(26.))
                    .child(div().size(px(8.)).rounded_full().bg(if on_all { tok::ok() } else { tok::text_tertiary() }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(tok::text())
                            .child(name(kind)),
                    )
                    .child(if on_all {
                        div().text_size(px(11.)).text_color(tok::text_tertiary()).child("on all").into_any_element()
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(tok::text_tertiary())
                                    .child(format!("on {n} of {}", clips.len())),
                            )
                            .child(
                                Button::new(("ed-fx-all", k)).label("Add to all").xsmall().outline().on_click(
                                    cx.listener(move |this, _, _, cx| this.add_to_all(kind_owned.clone(), cx)),
                                ),
                            )
                            .into_any_element()
                    }),
            );
        }
        Some(card.into_any_element())
    }

    /// Effect `kind` put on each picked clip that hasn't it (as the first clip that has it set
    /// it up).
    fn add_to_all(&mut self, kind: String, cx: &mut Context<Self>) {
        let picked = self.picked_pictures();
        let Some(seq) = self.seq() else { return };
        let model = picked
            .iter()
            .filter_map(|id| seq.clip(*id))
            .find_map(|c| c.effects.iter().find(|e| e.kind == kind).map(|e| (e.clone(), fx_keys(c, e.id))));
        let Some((model, keys)) = model else { return };
        self.change(
            |s| {
                for id in &picked {
                    if let Some(c) = s.clip_mut(*id)
                        && !c.effects.iter().any(|e| e.kind == kind)
                    {
                        let mut x = ClipEffect::new(model.kind.clone(), model.settings.clone());
                        x.on = model.on;
                        put_fx_keys(c, x.id, &keys);
                        c.effects.push(x);
                    }
                }
            },
            cx,
        );
    }
}

impl EditSession {
    /// A track's effects as rows: its dot, its name, › for its settings in place, ⋯.
    pub(super) fn track_fx_rows(
        &self,
        ti: usize,
        track: &lightair_render::sequence::Track,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut rows = div().flex().flex_col().gap_1();
        for (k, e) in track.effects.iter().enumerate() {
            let (eid, on) = (e.id, e.on);
            let open = self.fx.open_track == Some(eid);
            let name = catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string());
            let me = cx.entity().downgrade();
            let more = Button::new(("ed-tfx-more", k)).label("⋯").xsmall().ghost().dropdown_menu(move |menu, _, _| {
                let act = |f: Box<RowAction>| {
                    let me = me.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = me.update(cx, |this, cx| f(this, cx));
                    }
                };
                menu.item(PopupMenuItem::new("Duplicate").on_click(act(Box::new(move |this, cx| {
                    this.change(
                        |s| {
                            if let Some(t) = s.tracks.get_mut(ti)
                                && let Some(k) = t.effects.iter().position(|x| x.id == eid)
                            {
                                let mut copy =
                                    ClipEffect::new(t.effects[k].kind.clone(), t.effects[k].settings.clone());
                                copy.on = t.effects[k].on;
                                t.effects.insert(k + 1, copy);
                            }
                        },
                        cx,
                    )
                }))))
                .separator()
                .item(PopupMenuItem::new("Remove").on_click(act(Box::new(move |this, cx| {
                    this.change(
                        |s| {
                            if let Some(t) = s.tracks.get_mut(ti) {
                                t.effects.retain(|x| x.id != eid);
                            }
                        },
                        cx,
                    )
                }))))
            });
            let head = div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .bg(tok::bg_raised())
                .child(
                    div()
                        .id(("ed-tfx-dot", k))
                        .size(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if on { tok::ok() } else { tok::bg_selected() })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(
                                |s| {
                                    if let Some(x) =
                                        s.tracks.get_mut(ti).and_then(|t| t.effects.iter_mut().find(|x| x.id == eid))
                                    {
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
                        .text_size(px(12.5))
                        .text_color(if on { tok::text() } else { tok::text_tertiary() })
                        .child(name),
                )
                .child(
                    div()
                        .id(("ed-tfx-open", k))
                        .cursor_pointer()
                        .child(
                            ui::icon(if open { "chevron-down" } else { "chevron-right" })
                                .size(px(13.))
                                .text_color(tok::text_secondary()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fx.open_track = if this.fx.open_track == Some(eid) { None } else { Some(eid) };
                            cx.notify();
                        })),
                )
                .child(more);
            let mut row = div().flex().flex_col().child(head);
            if open {
                row = row.child(self.track_fx_settings(ti, e, cx));
            }
            rows = rows.child(row);
        }
        rows
    }

    /// A track effect's settings: the catalog's controls (a track's aren't keyed).
    fn track_fx_settings(&self, ti: usize, e: &ClipEffect, cx: &mut Context<Self>) -> Div {
        use catalog::Control;
        let mut body = div().flex().flex_col().gap_2().pl_3().py_1();
        let Some(def) = catalog::def(&e.kind) else { return body };
        let eid = e.id;
        let set = move |this: &mut Self, key: &'static str, v: serde_json::Value, cx: &mut Context<Self>| {
            this.change(
                |s| {
                    if let Some(x) = s.tracks.get_mut(ti).and_then(|t| t.effects.iter_mut().find(|x| x.id == eid)) {
                        x.settings.insert(key.into(), v);
                    }
                },
                cx,
            )
        };
        for (n, control) in def.controls.iter().enumerate() {
            match *control {
                Control::Slider(sl) => {
                    let v = e.settings.get(sl.key).and_then(serde_json::Value::as_f64).unwrap_or(sl.default) as f32;
                    let step = ((sl.max - sl.min) / 200.0) as f32;
                    body = body.child(self.number(
                        SharedString::from(format!("ed-tfx-{eid}-{n}")),
                        sl.label,
                        v,
                        sl.display(v as f64),
                        step,
                        step,
                        Some(sl.default as f32),
                        std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            set(this, sl.key, serde_json::json!(v.clamp(sl.min as f32, sl.max as f32)), cx)
                        }),
                        cx,
                    ));
                }
                Control::Choice { key, label: name, options, default } => {
                    let cur = e.settings.get(key).cloned().unwrap_or(default.json());
                    let current = options.iter().position(|(_, p)| p.json() == cur).unwrap_or(0);
                    let opts: Vec<(&'static str, usize)> =
                        options.iter().enumerate().map(|(i, (t, _))| (*t, i)).collect();
                    body = body.child(super::kit::row_of(name).child(self.chips_dyn(
                        ("ed-tfx-c", n),
                        &opts,
                        current,
                        move |this, i, cx| set(this, key, options[i].1.json(), cx),
                        cx,
                    )));
                }
                Control::Switch { key, label: name, default } => {
                    let cur = e.settings.get(key).and_then(serde_json::Value::as_bool).unwrap_or(default);
                    body = body.child(super::kit::row_of(name).child(self.chips_dyn(
                        ("ed-tfx-w", n),
                        &[("Off", false), ("On", true)],
                        cur,
                        move |this, v, cx| set(this, key, serde_json::json!(v), cx),
                        cx,
                    )));
                }
                _ => {}
            }
        }
        body
    }
}
