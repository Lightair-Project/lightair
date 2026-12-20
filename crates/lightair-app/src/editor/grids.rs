//! CapCut's grids of looks: the media panel's Effects, Transitions and Filters, and the
//! inspector's Animation (in, out, combo). Each is a thumbnail of what it does to sample
//! pictures (made once, `lightair_render::thumbs`); those that move play while the pointer is
//! over them. A click puts it on the picked clips; one dragged onto a clip puts it on that one.

use super::*;
use lightair_render::motion::Motion;
use lightair_render::sequence::{Clip, ClipEffect, Filter, FrameKind, Transition, TransitionKind};
use lightair_render::thumbs::{self, Slot, FRAMES, STILL};

/// A look a card puts on clips.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Look {
    Filter(usize),
    Effect(&'static str),
    /// A transition from the clip before (`None`: none).
    Transition(Option<TransitionKind>),
    /// A frame around the picture (`None`: none).
    Frame(Option<FrameKind>),
}

/// A look being dragged onto a clip.
#[derive(Clone)]
pub struct DraggedLook {
    pub(super) look: Look,
    name: SharedString,
    thumb: Option<PathBuf>,
}

impl Render for DraggedLook {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .rounded(px(8.))
            .bg(tok::bg_raised())
            .border_2()
            .border_color(tok::accent_primary())
            .shadow_lg()
            .text_size(px(11.))
            .text_color(tok::text())
            .child(div().w(px(80.)).h(px(45.)).rounded(px(4.)).overflow_hidden().bg(tok::bg_canvas_well()).children(self.thumb.clone().map(|p| img(p).size_full().object_fit(ObjectFit::Cover))))
            .child(self.name.clone())
    }
}

/// The thumbnails: where, whether they're made, and the card playing under the pointer.
pub(super) struct Thumbs {
    pub(super) dir: PathBuf,
    ready: bool,
    making: bool,
    hover: Option<(SharedString, usize)>,
    /// The card under the pointer was drawn since its last frame (a card that went away, with
    /// the pointer still there, never hears the pointer leave: its playing stops).
    hover_drawn: std::cell::Cell<bool>,
    _play: Option<Task<()>>,
}

impl Thumbs {
    pub(super) fn new() -> Thumbs {
        // (the version: made anew when what they show changes)
        let dir = lightair_platform::paths::data_dir().join("cache").join("looks").join("v1");
        Thumbs { ready: thumbs::ready(&dir), dir, making: false, hover: None, hover_drawn: std::cell::Cell::new(true), _play: None }
    }
}

/// Cards, `cols` a row (three, two when the panel is narrow), as wide as the panel lets them be.
pub(super) fn cards(cols: usize) -> Div {
    div().grid().grid_cols(cols as u16).gap_2()
}

/// A section's heading in the Looks panel: its name, and how many cards it has.
pub(super) fn section_head(name: &'static str, count: Option<usize>) -> Div {
    div()
        .pt_2()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tok::text())
        .child(name)
        .children(count.map(|n| div().text_size(px(11.)).font_weight(FontWeight::NORMAL).text_color(tok::text_tertiary()).child(n.to_string())))
}

impl EditSession {
    /// Makes the thumbnails, if they aren't (on a thread).
    pub(super) fn want_thumbs(&mut self) {
        if self.thumbs.ready || self.thumbs.making {
            return;
        }
        self.thumbs.making = true;
        let (dir, tx) = (self.thumbs.dir.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Done::Thumbs(thumbs::make(&dir)));
        });
    }

    pub(super) fn take_thumbs(&mut self, r: Result<(), String>, cx: &mut Context<Self>) {
        self.thumbs.making = false;
        match r {
            Ok(()) => self.thumbs.ready = true,
            Err(e) => {
                tracing::warn!("looks' thumbnails: {e}");
                self.note = Some("The looks' thumbnails couldn't be made.".into());
            }
        }
        cx.notify();
    }

    /// The pointer over (or off) a card that moves: it plays.
    fn hover_card(&mut self, key: SharedString, over: bool, cx: &mut Context<Self>) {
        if !over {
            if self.thumbs.hover.as_ref().is_some_and(|(k, _)| *k == key) {
                self.thumbs.hover = None;
                self.thumbs._play = None;
                cx.emit(Tick::Cards);
            }
            return;
        }
        self.thumbs.hover = Some((key, 0));
        self.thumbs.hover_drawn.set(true);
        self.thumbs._play = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(130)).await;
                let going = this.update(cx, |this, cx| match &mut this.thumbs.hover {
                    Some(_) if !this.thumbs.hover_drawn.replace(false) => {
                        this.thumbs.hover = None;
                        false
                    }
                    Some((_, f)) => {
                        *f = (*f + 1) % FRAMES;
                        cx.emit(Tick::Cards);
                        true
                    }
                    None => false,
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        }));
        cx.emit(Tick::Cards);
    }

    /// A card: its thumbnail (`frames`: one, or the frames it plays), its name; `on`: what the
    /// picked clip has.
    #[allow(clippy::too_many_arguments)]
    fn thumb_card(&self, key: impl Into<SharedString>, name: &'static str, (frames, still): (Vec<PathBuf>, usize), on: bool, drag: Option<Look>, click: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        let key: SharedString = key.into();
        let moving = frames.len() > 1;
        if self.thumbs.hover.as_ref().is_some_and(|(k, _)| *k == key) {
            self.thumbs.hover_drawn.set(true);
        }
        let frame = match &self.thumbs.hover {
            Some((k, f)) if *k == key && moving => *f,
            _ if moving => still,
            _ => 0,
        };
        let picture = frames.get(frame).cloned().filter(|_| self.thumbs.ready);
        let thumb = frames.get(still.min(frames.len().saturating_sub(1))).cloned().filter(|_| self.thumbs.ready);
        let hover_key = key.clone();
        self.card_with(key, name, picture, thumb, on, drag, click, cx)
            .when(moving, |d| d.on_hover(cx.listener(move |this, over: &bool, _, cx| this.hover_card(hover_key.clone(), *over, cx))))
    }

    /// A card with one picture (made elsewhere: the Frames cards).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn picture_card(&self, key: impl Into<SharedString>, name: &'static str, picture: Option<PathBuf>, on: bool, drag: Option<Look>, click: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        self.card_with(key.into(), name, picture.clone(), picture, on, drag, click, cx)
    }

    /// Every card's look: a 16:9 picture (a spinner until it's made) with the ring and a check
    /// when it's on, its name under it; click puts it on, drag puts it on a clip.
    #[allow(clippy::too_many_arguments)]
    fn card_with(&self, key: SharedString, name: &'static str, picture: Option<PathBuf>, thumb: Option<PathBuf>, on: bool, drag: Option<Look>, click: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        let (ring, moving) = super::backgrounds::ring(&ElementId::Name(SharedString::from(format!("{key}-ring"))), on);
        div()
            .id(key.clone())
            .flex()
            .flex_col()
            .gap_1()
            .w_full().min_w_0()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .w_full()
                    .aspect_ratio(16.0 / 9.0)
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(tok::bg_raised())
                    .border_2()
                    .border_color(if on { ring } else { rgba(0x00000000).into() })
                    .when(!on, |d| d.hover(|d| d.border_color(tok::border_strong())))
                    .map(|d| match picture {
                        Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Cover)),
                        None => d.flex().items_center().justify_center().child(ui::icon("loader").size(px(14.)).text_color(tok::text_tertiary())),
                    })
                    .when(on, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(3.))
                                .top(px(3.))
                                .size(px(14.))
                                .rounded_full()
                                .bg(tok::accent_primary())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(ui::icon("check").size(px(10.)).text_color(tok::text_inverse())),
                        )
                    })
                    .child(ui::motion::ticking(moving)),
            )
            .child(div().text_size(px(11.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(if on { tok::text() } else { tok::text_secondary() }).child(name))
            .tooltip(ui::tip(name))
            .on_click(cx.listener(move |this, _, _, cx| click(this, cx)))
            .when_some(drag, |d, look| {
                let dragged = DraggedLook { look, name: name.into(), thumb };
                d.on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
            })
    }

    /// A "none" card (takes it off), in the cards' style.
    pub(super) fn none_card(&self, key: &'static str, on: bool, click: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        self.glyph_card(key, "None", "None", "ban", on, click, cx)
    }

    /// A card showing a glyph rather than a picture (None, Adjustment layer).
    #[allow(clippy::too_many_arguments)]
    fn glyph_card(&self, key: &'static str, name: &'static str, tip: &'static str, glyph: &'static str, on: bool, click: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        let (ring, moving) = super::backgrounds::ring(&ElementId::Name(SharedString::from(format!("{key}-ring"))), on);
        div()
            .id(key)
            .flex()
            .flex_col()
            .gap_1()
            .w_full().min_w_0()
            .cursor_pointer()
            .child(
                div()
                    .w_full()
                    .aspect_ratio(16.0 / 9.0)
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .border_2()
                    .border_color(if on { ring } else { rgba(0x00000000).into() })
                    .when(!on, |d| d.hover(|d| d.border_color(tok::border_strong())))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::icon(glyph).size(px(18.)).text_color(tok::text_secondary()))
                    .child(ui::motion::ticking(moving)),
            )
            .child(div().text_size(px(11.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(if on { tok::text() } else { tok::text_secondary() }).child(name))
            .tooltip(ui::tip(tip))
            .on_click(cx.listener(move |this, _, _, cx| click(this, cx)))
    }

    /// What a click on a look changes: the picked clips with pictures, else the top clip with a
    /// picture at the playhead.
    pub(super) fn look_targets(&self) -> Vec<Id> {
        let picked = self.picked_pictures();
        if !picked.is_empty() {
            return picked;
        }
        let Some(seq) = self.seq() else { return Vec::new() };
        let t = self.playhead;
        seq.tracks
            .iter()
            .rev()
            .filter(|tr| tr.kind == TrackKind::Video && !tr.hidden)
            .find_map(|tr| tr.clips.iter().find(|c| !c.adjustment && c.start_ms <= t && t < c.end_ms()).map(|c| c.id))
            .into_iter()
            .collect()
    }

    /// "Applies to" names them: a clip's name, "3 clips", or nothing at the playhead.
    pub(super) fn look_targets_label(&self) -> Option<String> {
        let targets = self.look_targets();
        let seq = self.view()?;
        match targets.as_slice() {
            [] => None,
            [one] => seq.seq.clip(*one).map(|c| docked::clip_name(&seq, c)),
            many => Some(format!("{} clips", many.len())),
        }
    }

    /// The picked clips that have pictures.
    pub(super) fn picked_pictures(&self) -> Vec<Id> {
        let Some(seq) = self.seq() else { return Vec::new() };
        self.picked_clips().into_iter().filter(|c| seq.find(*c).is_some_and(|(t, _)| seq.tracks[t].kind == TrackKind::Video)).collect()
    }

    /// The first picked clip with a picture.
    pub(super) fn picked_picture(&self) -> Option<Clip> {
        let id = *self.look_targets().first()?;
        self.seq()?.clip(id).cloned()
    }

    /// Puts `look` on `clips` (the picked ones if empty).
    pub(super) fn apply_look(&mut self, look: Look, clips: Vec<Id>, cx: &mut Context<Self>) {
        let clips = if clips.is_empty() { self.look_targets() } else { clips };
        if clips.is_empty() {
            self.note = Some("Pick a clip, or move the playhead over one (or drag this onto one).".into());
            cx.notify();
            return;
        }
        match look {
            Look::Filter(i) => {
                let f = Filter::PRESETS[i].1;
                self.change(|s| clips.iter().for_each(|c| if let Some(c) = s.clip_mut(*c) { c.filter = f }), cx);
            }
            Look::Effect(kind) => {
                // on all of them already: taken off; else put on those without it
                let all = self.seq().is_some_and(|s| clips.iter().filter_map(|c| s.clip(*c)).all(|c| c.effects.iter().any(|e| e.kind == kind)));
                let settings = catalog_defaults(kind);
                self.change(
                    |s| {
                        for c in &clips {
                            let Some(c) = s.clip_mut(*c) else { continue };
                            if all {
                                c.effects.retain(|e| e.kind != kind);
                            } else if !c.effects.iter().any(|e| e.kind == kind) {
                                c.effects.push(ClipEffect::new(kind, settings.clone()));
                            }
                        }
                    },
                    cx,
                );
                if !all {
                    self.tab = InspectorTab::Effects;
                }
            }
            Look::Frame(kind) => self.put_frame(kind, &clips, cx),
            Look::Transition(kind) => {
                let ok: Vec<Id> = self.seq().map(|s| clips.iter().copied().filter(|c| s.before(*c).is_some()).collect()).unwrap_or_default();
                if ok.is_empty() && kind.is_some() {
                    self.note = Some("A transition goes across a cut: pick a clip right after another on its track.".into());
                    cx.notify();
                    return;
                }
                self.change(
                    |s| {
                        for id in &ok {
                            let longest = s.before(*id).map_or(0, Clip::len_ms).min(s.clip(*id).map_or(0, Clip::len_ms)).max(100);
                            if let Some(c) = s.clip_mut(*id) {
                                let dur = c.transition.map_or(500, |t| t.duration_ms);
                                c.transition = kind.map(|kind| Transition { kind, duration_ms: dur.min(longest), ..c.transition.unwrap_or_default() });
                            }
                        }
                    },
                    cx,
                );
            }
        }
    }

    // ------------------------------------------------------------ the media panel's tabs

    /// The colour looks (the clip's filter presets: one at a time, fine-tuned in Adjust), None
    /// first, as the Effects tab's first section; `None` when none match `query`.
    fn colour_looks(&self, query: &str, cols: usize, cx: &mut Context<Self>) -> Option<Div> {
        let current = self.picked_picture().map(|c| c.filter);
        let mut grid = cards(cols);
        let mut n = 0;
        let section = "colour looks";
        for (i, (name, f)) in Filter::PRESETS.iter().enumerate() {
            let name = if i == 0 { "None" } else { *name };
            if !query.is_empty() && !name.to_lowercase().contains(query) && !section.contains(query) {
                continue;
            }
            n += 1;
            let on = current == Some(*f);
            let card = if i == 0 {
                self.none_card("ed-filter-0", on, move |this, cx| this.apply_look(Look::Filter(0), Vec::new(), cx), cx)
            } else {
                self.thumb_card(format!("ed-filter-{i}"), name, (vec![thumbs::filter(&self.thumbs.dir, i)], 0), on, Some(Look::Filter(i)), move |this, cx| this.apply_look(Look::Filter(i), Vec::new(), cx), cx)
            };
            grid = grid.child(card);
        }
        (n > 0).then(|| div().flex().flex_col().gap_2().pb_2().child(section_head("Colour looks", Some(n))).child(grid))
    }

    /// Whether the Effects tab has anything for `query` (its colour looks or a category).
    pub(super) fn effects_match(&self, query: &str) -> bool {
        let section = "colour looks";
        section.contains(query) || Filter::PRESETS.iter().any(|(n, _)| n.to_lowercase().contains(query)) || !self.effect_categories(query).is_empty()
    }

    /// The Effects categories that have cards for `query`, in order.
    pub(super) fn effect_categories(&self, query: &str) -> Vec<lightair_model::catalog::Category> {
        let all = thumbs::effects();
        lightair_model::catalog::Category::ALL
            .into_iter()
            .filter(|cat| all.iter().any(|d| d.category == *cat && (query.is_empty() || d.name.to_lowercase().contains(query) || cat.name().to_lowercase().contains(query))))
            .collect()
    }

    /// The Effects: the colour looks first, then the catalog's effects by category (each
    /// section one child, so the chips can scroll to it), the adjustment layer the first card.
    pub(super) fn effects_tab(&self, query: &str, cols: usize, cx: &mut Context<Self>) -> Div {
        let has: Vec<String> = self.picked_picture().map(|c| c.effects.iter().map(|e| e.kind.clone()).collect()).unwrap_or_default();
        let all = thumbs::effects();
        let mut body = div().flex().flex_col().children(self.colour_looks(query, cols, cx));
        let adjustment = query.is_empty() || "adjustment layer".contains(query);
        for (n, cat) in self.effect_categories(query).into_iter().enumerate() {
            let defs: Vec<_> = all.iter().filter(|d| d.category == cat && (query.is_empty() || d.name.to_lowercase().contains(query) || cat.name().to_lowercase().contains(query))).collect();
            let mut grid = cards(cols);
            if n == 0 && adjustment {
                grid = grid.child(self.glyph_card("ed-adjustment-card", "Adjustment layer", "Adjustment layer: effects, a filter and a grade over everything under it. Added at the playhead, or between the in and out marks.", "layers", false, |this, cx| this.add_adjustment_layer(cx), cx));
            }
            for d in &defs {
                let kind = d.kind;
                let on = has.iter().any(|k| k == kind);
                grid = grid.child(self.thumb_card(format!("ed-fx-{kind}"), d.name, (vec![thumbs::effect(&self.thumbs.dir, kind)], 0), on, Some(Look::Effect(kind)), move |this, cx| this.apply_look(Look::Effect(kind), Vec::new(), cx), cx));
            }
            body = body.child(div().flex().flex_col().gap_2().pb_2().child(section_head(cat.name(), Some(defs.len()))).child(grid));
        }
        body
    }

    /// The Transitions (lightair-docs plans/transitions.md, the panel): one bar (a kind menu
    /// and ☆ for the starred ones), then each kind's transitions, four to a row where there's
    /// room; each card plays while the pointer's over it, a red dot marks the new ones and LIVE
    /// Live's. Drag one to a cut, double-click it to put it on the cut nearest the playhead, or
    /// click it with a clip after a cut picked.
    pub(super) fn transitions_tab(&self, query: &str, cols: usize, cx: &mut Context<Self>) -> Div {
        let current = self.picked_picture().and_then(|c| c.transition.map(|t| t.kind));
        let cols = if self.looks_width.get() >= 360.0 { 4 } else { cols };
        let favs = self.trans_favourites();
        let me = cx.entity().downgrade();
        let section_now = self.trans_section.get();
        let only_favs = self.trans_only_favs.get();
        let kinds_menu = gpui_kit::component::button::Button::new("ed-tr-kinds")
            .label(section_now.unwrap_or("All kinds"))
            .xsmall()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for s in std::iter::once(None).chain(TransitionKind::SECTIONS.iter().map(|s| Some(*s))) {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(s.unwrap_or("All kinds")).checked(s == section_now).on_click(move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| {
                            this.trans_section.set(s);
                            cx.notify();
                        });
                    }));
                }
                menu
            });
        let star = div()
            .id("ed-tr-favs")
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .border_1()
            .border_color(if only_favs { tok::live() } else { tok::border_strong() })
            .cursor_pointer()
            .child(ui::icon("star").size(px(12.)).text_color(if only_favs { tok::live() } else { tok::text_secondary() }))
            .tooltip(ui::tip("Only the starred ones"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.trans_only_favs.set(!only_favs);
                cx.notify();
            }));
        let mut body = div().flex().flex_col().gap_3().child(div().flex().items_center().gap_1p5().child(kinds_menu).child(div().flex_1()).child(star));
        let mut shown = 0;
        for section in TransitionKind::SECTIONS {
            if section_now.is_some_and(|s| s != section) {
                continue;
            }
            let mut grid = cards(cols);
            let mut n = 0;
            for (i, (name, kind)) in TransitionKind::ALL.iter().enumerate() {
                let kind = *kind;
                if kind.section() != section || (!query.is_empty() && !name.to_lowercase().contains(query)) || (only_favs && !favs.contains(&kind)) {
                    continue;
                }
                n += 1;
                let frames = (0..FRAMES).map(|f| thumbs::transition(&self.thumbs.dir, i, f)).collect();
                let starred = favs.contains(&kind);
                let card = self
                    .thumb_card(format!("ed-tr-{i}"), name, (frames, STILL), current == Some(kind), Some(Look::Transition(Some(kind))), move |this, cx| this.apply_look(Look::Transition(Some(kind)), Vec::new(), cx), cx)
                    .relative()
                    .group(SharedString::from(format!("ed-tr-card-{i}")))
                    // new: a red dot; Live's: LIVE
                    .when(kind.is_new(), |d| d.child(div().absolute().top(px(5.)).left(px(5.)).size(px(6.)).rounded_full().bg(tok::live())))
                    .when(kind.from_live(), |d| {
                        d.child(div().absolute().top(px(4.)).left(px(4.)).px_1().rounded(px(3.)).bg(rgba(0x000000A0)).text_size(px(9.)).text_color(tok::text_secondary()).child("LIVE"))
                    })
                    // ☆ to star it (shown on hover, or when starred)
                    .child(
                        div()
                            .id(SharedString::from(format!("ed-tr-star-{i}")))
                            .absolute()
                            .top(px(3.))
                            .right(px(3.))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .bg(rgba(0x000000A0))
                            .when(!starred, |d| d.invisible().group_hover(SharedString::from(format!("ed-tr-card-{i}")), |d| d.visible()))
                            .child(ui::icon("star").size(px(10.)).text_color(if starred { tok::warn() } else { tok::text_secondary() }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_trans_favourite(kind, cx);
                            })),
                    )
                    // a double-click: on the cut nearest the playhead
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        if ev.click_count() >= 2 {
                            this.place_transition_near_playhead(kind, cx);
                        }
                    }));
                grid = grid.child(card);
            }
            if n > 0 {
                shown += n;
                body = body.child(div().flex().flex_col().gap_2().child(section_head(section, Some(n))).child(grid));
            }
        }
        if shown == 0 {
            body = body.child(super::looks::line(if only_favs { "Star transitions to keep them here." } else { "No transition matches." }));
        }
        body
    }

    // ------------------------------------------------------------ the inspector's Animation

    pub(super) fn animation_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let (cid, slot) = (c.id, self.anim_slot);
        let current = match slot {
            Slot::In => c.motion.enter,
            Slot::Out => c.motion.exit,
            Slot::Combo => c.motion.combo,
        };
        let set = move |this: &mut Self, m: Option<Motion>, cx: &mut Context<Self>| {
            this.change(
                |s| {
                    if let Some(c) = s.clip_mut(cid) {
                        match slot {
                            Slot::In => c.motion.enter = m,
                            Slot::Out => c.motion.exit = m,
                            Slot::Combo => c.motion.combo = m,
                        }
                        // a combo is the whole clip; in and out are its ends
                        if m.is_some() {
                            if slot == Slot::Combo {
                                c.motion.enter = None;
                                c.motion.exit = None;
                            } else {
                                c.motion.combo = None;
                            }
                        }
                    }
                },
                cx,
            )
        };
        let len = c.len_ms();
        let mut grid = cards(3).child(self.none_card("ed-anim-none", current.is_none(), move |this, cx| set(this, None, cx), cx));
        for (i, (name, kind)) in slot.kinds().iter().enumerate() {
            let kind = *kind;
            let frames = (0..FRAMES).map(|f| thumbs::animation(&self.thumbs.dir, slot, i, f)).collect();
            let on = current.is_some_and(|m| m.kind == kind);
            let keep = current.map(|m| m.ms);
            grid = grid.child(self.thumb_card(format!("ed-anim-{slot:?}-{i}"), name, (frames, slot.still()), on, None, move |this, cx| {
                let ms = keep.unwrap_or(if slot == Slot::Combo { 2_000 } else { 500.min(len / 2).max(100) });
                set(this, Some(Motion { kind, ms }), cx)
            }, cx));
        }
        let slots = [("In", Slot::In), ("Out", Slot::Out), ("Combo", Slot::Combo)];
        let mut body = body
            .child(
                div()
                    .pt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(self.segmented("ed-anim-slot".into(), &slots, slot, |this, v, cx| {
                        this.anim_slot = v;
                        cx.notify();
                    }, cx)))
                    .child(ui::info(
                        ("ed-anim-tip", slot as usize),
                        match slot {
                            Slot::In => "How it comes in, over its first moments. Point at one to see it move.",
                            Slot::Out => "How it goes out, over its last moments.",
                            Slot::Combo => "One movement across the whole clip (instead of in and out).",
                        },
                    )),
            )
            .child(grid);
        if let Some(m) = current {
            body = match slot {
                Slot::Combo => body.child(label("SPEED")).child(self.chips("ed-anim-speed", &[("Slow", 4_000u64), ("Normal", 2_000), ("Fast", 1_000)], m.ms, move |this, v, cx| set(this, Some(Motion { ms: v, ..m }), cx), cx)),
                _ => {
                    let longest = (len / 2).max(100);
                    let options: Vec<(&'static str, u64)> = [("0.3 s", 300u64), ("0.5 s", 500), ("1 s", 1_000), ("1.5 s", 1_500), ("2 s", 2_000)].into_iter().filter(|(_, v)| *v <= longest).collect();
                    body.child(label("DURATION")).child(self.chips("ed-anim-ms", &options, m.ms, move |this, v, cx| set(this, Some(Motion { ms: v, ..m }), cx), cx))
                }
            };
        }
        body
    }
}

fn catalog_defaults(kind: &str) -> serde_json::Map<String, serde_json::Value> {
    lightair_model::catalog::def(kind).map(|d| d.defaults()).unwrap_or_default()
}

impl EditSession {
    /// For the check hook: a transition and an effect put on from the grids (the Transitions
    /// tab showing); or (`second`) an animation coming in, in the inspector, with Effects shown.
    pub fn hook_grids(&mut self, second: bool, cx: &mut Context<Self>) {
        let videos: Vec<Id> = self.seq().map(|s| s.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter().map(|c| c.id)).collect()).unwrap_or_default();
        let Some(first) = videos.first().copied() else { return };
        if second {
            self.pick_only(Some(first));
            self.apply_look(Look::Effect("fx.vhs"), vec![first], cx);
            self.change(|s| if let Some(c) = s.clip_mut(first) { c.motion.enter = Some(Motion { kind: lightair_render::motion::MotionKind::ZoomIn, ms: 1_000 }) }, cx);
            self.left = LeftTab::Effects;
            self.tab = InspectorTab::Animation;
            self.seek(400, cx);
        } else {
            let after = videos.iter().copied().find(|c| self.seq().is_some_and(|s| s.before(*c).is_some()));
            let pick = after.unwrap_or(first);
            self.pick_only(Some(pick));
            self.apply_look(Look::Transition(Some(TransitionKind::Spin)), vec![pick], cx);
            self.apply_look(Look::Filter(3), vec![pick], cx);
            self.left = LeftTab::Transitions;
            self.tab = InspectorTab::Transition;
        }
        cx.notify();
    }
}
