//! A project's canvases (docs/editor-ui.md, "Canvases"): a tab per canvas over the player, each
//! with its own size, frame rate, background, export preset, safe areas and timeline; the
//! project's media shared by them all. **+** makes an empty canvas at a size, or copies the one
//! shown to a new size with its pictures refitted; after that the two are edited apart.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::exporter::PRESETS;
use lightair_render::sequence::{Refit, SafeArea};

use super::EditSession;
use super::export::offered_here;
use super::looks::label;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// The shapes **+** offers: name and size.
const SHAPES: [(&str, (u32, u32)); 4] =
    [("Landscape", (1920, 1080)), ("Vertical", (1080, 1920)), ("Square", (1080, 1080)), ("Portrait", (1080, 1350))];

/// A canvas's shape, drawn small (as Live's canvas tabs have it).
/// A free name for a copy of the canvas called `name`: "Landscape copy", then "Landscape copy 2"…
pub(crate) fn copy_name(project: &lightair_render::sequence::Project, name: &str) -> String {
    let taken = |n: &str| project.canvases.iter().any(|c| c.name.eq_ignore_ascii_case(n));
    let base = format!("{name} copy");
    if !taken(&base) {
        return base;
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).expect("a free name")
}

fn glyph(size: (u32, u32)) -> Div {
    let (w, h) = match size.0.cmp(&size.1) {
        std::cmp::Ordering::Greater => (14.0, 9.0),
        std::cmp::Ordering::Less => (8.0, 13.0),
        std::cmp::Ordering::Equal => (11.0, 11.0),
    };
    div().flex_none().w(px(w)).h(px(h)).rounded(px(2.)).border_1().border_color(tok::text_secondary())
}

impl EditSession {
    /// The canvas shown, as its tab names it.
    /// The picked clips made into a compound clip (one clip playing their own timeline).
    pub(super) fn make_compound(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_clips();
        if picked.is_empty() {
            return;
        }
        let canvas = self.canvas;
        let n = self.project.as_ref().map_or(0, |p| p.compounds.len()) + 1;
        let mut made = None;
        self.change_project(|p| made = p.make_compound(canvas, &picked, &format!("Compound {n}")), cx);
        if let Some((_, clip)) = made {
            self.pick_only(Some(clip));
        }
    }

    /// Opens a compound clip's own timeline (the way back above the player).
    pub(super) fn open_compound(&mut self, clip: Id, cx: &mut Context<Self>) {
        if self.seq().and_then(|s| s.clip(clip)).is_some_and(|c| c.is_scene()) {
            return self.open_scene(clip, None, cx);
        }
        let Some(inner) = self.seq().and_then(|s| s.clip(clip)).and_then(|c| c.compound) else { return };
        let here = self.canvas;
        self.compound_trail.push(here);
        self.enter(inner, cx);
    }

    /// Back out of the compound clip being edited (to where it was opened from).
    pub(super) fn close_compound(&mut self, cx: &mut Context<Self>) {
        if self.outer_scene().is_some() {
            return self.leave_scene(cx);
        }
        if let Some(outer) = self.compound_trail.pop() {
            self.enter(outer, cx);
        }
    }

    /// A compound clip taken apart: its clips back on the timeline.
    pub(super) fn break_apart(&mut self, clip: Id, cx: &mut Context<Self>) {
        let canvas = self.canvas;
        let mut out = Vec::new();
        self.change_project(
            |p| {
                out = p.break_apart(canvas, clip);
                // (the track the compound clip was on, left empty, goes)
                if let Some(mut s) = p.seq_mut(canvas) {
                    s.tidy();
                }
            },
            cx,
        );
        self.picked = out;
        cx.notify();
    }

    /// Shows a canvas or a compound's timeline (as `show_canvas`, without the trail).
    pub(super) fn enter(&mut self, id: Id, cx: &mut Context<Self>) {
        self.stop(cx);
        self.pick_only(None);
        self.zoom_sel = None;
        self.layout_sel = None;
        self.marquee = None;
        self.ghost = None;
        self.text_edit = None;
        self.canvas = id;
        self.revision += 1;
        self.playhead = self.playhead.min(self.seq().map_or(0, |s| s.duration_ms()));
        self.pending.lock().unwrap().seq = self.owned();
        self.request(self.playhead);
        cx.notify();
    }

    /// Shows another canvas: its timeline, its picture, its settings in the inspector.
    pub(super) fn show_canvas(&mut self, id: Id, cx: &mut Context<Self>) {
        if id == self.canvas || self.project.as_ref().is_none_or(|p| p.canvas(id).is_none()) {
            return;
        }
        // (out of any compound clip being edited)
        self.compound_trail.clear();
        self.stop(cx);
        // what's picked and dragged is the other canvas's (its clips' ids aren't this one's)
        self.pick_only(None);
        self.zoom_sel = None;
        self.layout_sel = None;
        self.marquee = None;
        self.ghost = None;
        self.text_edit = None;
        self.canvas = id;
        self.revision += 1;
        self.playhead = self.playhead.min(self.seq().map_or(0, |s| s.duration_ms()));
        self.pending.lock().unwrap().seq = self.owned();
        self.request(self.playhead);
        self.clean_voices(cx);
        cx.notify();
    }

    /// An empty canvas at `size` (named by its shape), shown.
    fn new_canvas(&mut self, size: (u32, u32), cx: &mut Context<Self>) {
        let fps = self.seq().map_or(30.0, |s| s.fps);
        let mut made = None;
        self.change_project(|p| made = Some(p.add_canvas(None, size, fps)), cx);
        if let Some(id) = made {
            self.show_canvas(id, cx);
        }
    }

    /// The canvas shown copied at `size`, its pictures refitted, shown.
    fn copy_canvas(&mut self, size: (u32, u32), cx: &mut Context<Self>) {
        let from = self.canvas;
        let mut made = None;
        self.change_project(|p| made = p.copy_canvas(from, size, Refit::Fill, None), cx);
        if let Some(id) = made {
            self.show_canvas(id, cx);
        }
    }

    /// A copy of canvas `id` at its own size, just after it ("Landscape copy"), shown: the same
    /// timeline, edited apart from then on.
    pub(super) fn duplicate_canvas(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some((size, name)) = self.project.as_ref().and_then(|p| {
            let c = p.canvas(id)?;
            Some((c.sequence.size, copy_name(p, &c.name)))
        }) else {
            return;
        };
        let mut made = None;
        self.change_project(|p| made = p.copy_canvas(id, size, Refit::Fill, Some(&name)), cx);
        if let Some(id) = made {
            self.show_canvas(id, cx);
        }
    }

    fn delete_canvas(&mut self, id: Id, cx: &mut Context<Self>) {
        let next = self.project.as_ref().and_then(|p| {
            let i = p.canvas_index(id)?;
            p.canvases.get(if i == 0 { 1 } else { i - 1 }).map(|c| c.id)
        });
        let Some(next) = next else { return };
        if id == self.canvas {
            self.show_canvas(next, cx);
        }
        self.change_project(
            |p| {
                p.delete_canvas(id);
            },
            cx,
        );
    }

    /// For the check driver: a canvas at `size` (empty, or the one shown copied), or the `n`th
    /// shown.
    pub fn check_canvas(&mut self, size: Option<(u32, u32)>, copy: bool, show: Option<usize>, cx: &mut Context<Self>) {
        match (size, show) {
            (Some(size), _) if copy => self.copy_canvas(size, cx),
            (Some(size), _) => self.new_canvas(size, cx),
            // ("canvas safe": the social apps' safe area on the canvas shown)
            (None, None) => self.change(|s| s.safe_area = Some(SafeArea::Social), cx),
            (None, Some(n)) => {
                if let Some(id) = self.project.as_ref().and_then(|p| p.canvases.get(n)).map(|c| c.id) {
                    self.show_canvas(id, cx);
                }
            }
        }
    }

    /// For the check driver: the `n`th clip of the canvas shown picked (its inspector shown).
    pub fn check_pick(&mut self, n: usize, tab: &str, cx: &mut Context<Self>) {
        // ("layout", "layout-open": the nth stretch on the layouts track picked, its Camera fold
        // shut or open; "layout-add": a side by side added at the playhead, n ms in)
        // ("layout-kind:<name>": the picked stretch made that layout; "layout-follow": it follows
        // the speaker; "layout-maker": the Layout maker opened from it; "layout-fix": its cuts
        // made fixed)
        if let Some(name) = tab.strip_prefix("layout-kind:") {
            self.pick_layout(Some(n), cx);
            if let Some(k) =
                lightair_render::edit::LayoutKind::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(name))
            {
                self.change_layout(|l| l.kind = k, cx);
            }
            return;
        }
        if tab == "layout-follow" {
            self.pick_layout(Some(n), cx);
            self.set_follow(true, cx);
            return;
        }
        if tab == "layout-maker" {
            self.pick_layout(Some(n), cx);
            self.open_layout_maker_from(n, cx);
            return;
        }
        if tab == "layout-fix" {
            self.fix_follow_cuts(n, cx);
            return;
        }
        if tab.starts_with("layout") {
            self.look_open.remove("camera");
            if tab == "layout-open" {
                self.look_open.insert("camera");
            }
            if tab == "layout-add" {
                self.seek(n as u64, cx);
                self.add_layout_at(n as u64, lightair_render::edit::LayoutKind::SideBySide, cx);
                tracing::info!(layouts = ?self.seq().map(|s| s.layouts.iter().map(|l| (l.start_ms, l.end_ms, l.kind)).collect::<Vec<_>>()), "CHECK layout added");
            } else {
                self.pick_layout(Some(n), cx);
            }
            return;
        }
        // ("key:<ms>": the nth clip picked and its key at <ms> from its start picked, as a click
        // on its diamond does)
        if let Some(ms) = tab.strip_prefix("key:").and_then(|m| m.parse::<u64>().ok()) {
            self.check_pick(n, "", cx);
            if let Some(clip) = self.selected {
                self.pick_key(clip, ms, false, cx);
            }
            return;
        }
        // ("transition": the nth clip's transition picked, as a click on its block does;
        // "ghost:<x>": a transition held over the nth track's lane at x px, as a drag from the
        // Looks panel shows it)
        if tab == "transition" {
            let id = self.seq().and_then(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).nth(n)).map(|c| c.id);
            self.pick_only(None);
            self.picked_transition = id;
            cx.notify();
            return;
        }
        if let Some(x) = tab.strip_prefix("ghost:").and_then(|x| x.parse::<f32>().ok()) {
            self.transition_drag_over(n, x, cx);
            return;
        }
        // ("source": the nth medium opened in Source, as a double-click in Media does)
        if tab == "source" {
            if let Some(id) = self.project.as_ref().and_then(|p| p.media.get(n)).map(|m| m.id) {
                self.open_source(id, 0, cx);
            }
            return;
        }
        // ("zoom": the nth zoom on the zoom track picked, its inspector shown)
        if tab == "zoom" {
            self.pick_only(None);
            self.zoom_sel = Some((Id::nil(), n));
            cx.notify();
            return;
        }
        // ("screen-zoom": the nth zoom of the first screen that has any on it; "-place": looking at one
        // place; "-move", "-all": it, or all of them, moved to the canvas zooms)
        if let Some(what) = tab.strip_prefix("screen-zoom") {
            let zoomed = |t: &lightair_render::sequence::Track| t.clips.iter().find(|c| !c.zooms.is_empty()).map(|c| c.id);
            if let Some(clip) = self.seq().and_then(|s| s.tracks.iter().find_map(zoomed)) {
                self.pick_screen_zoom(clip, n, cx);
                match what {
                    "-place" => self.change_screen_zoom(
                        |z| z.focus = lightair_render::edit::Focus::Point { x: 0.3, y: 0.35 },
                        cx,
                    ),
                    "-move" => self.move_to_canvas(clip, Some(n), cx),
                    "-all" => self.move_to_canvas(clip, None, cx),
                    _ => {}
                }
            }
            return;
        }
        // ("video": its Video tab)
        if tab == "video" {
            self.tab = super::InspectorTab::Video;
        }
        let id = self.seq().and_then(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).nth(n)).map(|c| c.id);
        self.pick_only(id);
        // ("draw": its Compose tab, a mask's shape being drawn)
        if tab == "draw"
            && let Some(id) = id
        {
            self.tab = super::InspectorTab::Compose;
            self.drawing = Some(super::compose::Drawing { clip: id, points: Vec::new() });
        }
        // ("screen", "screen-open": a take's Screen tab, its folded sections shut or open)
        if tab.starts_with("screen") {
            self.tab = super::InspectorTab::Screen;
            self.look_open.clear();
            if tab == "screen-open" {
                self.look_open.extend(["pointer", "zoom"]);
            }
        }
        // ("compose": its Compose tab, with an ellipse mask and a green key, for a look)
        if tab == "compose"
            && let Some(id) = id
        {
            self.tab = super::InspectorTab::Compose;
            self.change(
                |s| {
                    if let Some(c) = s.clip_mut(id) {
                        c.key = Some(lightair_render::sequence::Keyer::green());
                        c.masks
                            .push(lightair_render::sequence::Mask::new(lightair_render::sequence::MaskShape::Ellipse));
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Its name being typed, in its tab.
    fn start_renaming_canvas(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project.as_ref().and_then(|p| p.canvas(id)).map(|c| c.name.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| s.set_value(name, window, cx));
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let typed = input.read(cx).value().trim().to_string();
                this.canvas_naming = None;
                if !typed.is_empty() {
                    this.change_project(
                        |p| {
                            p.rename_canvas(id, &typed);
                        },
                        cx,
                    );
                }
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.canvas_naming = Some((id, input));
        cx.notify();
    }

    /// The tabs over the player: one per canvas, then **+**.
    pub(super) fn canvas_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.project else { return div().into_any_element() };
        // inside a compound clip: the way back, and where it is
        if let Some(outer) = self.compound_trail.last() {
            let back = p.canvas(*outer).or_else(|| p.compound(*outer)).map(|c| c.name.clone()).unwrap_or_default();
            let here = self.canvas_label().unwrap_or_default();
            let scene = self.outer_scene().is_some();
            return div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .h(px(36.))
                .px_2()
                .border_b_1()
                .border_color(tok::border())
                .child(
                    Button::new("ed-compound-back")
                        .label(back)
                        .icon(ui::icon("arrow-left"))
                        .xsmall()
                        .ghost()
                        .min_w_0()
                        .flex_shrink_1()
                        .on_click(cx.listener(|this, _, _, cx| this.close_compound(cx))),
                )
                .child(ui::icon("chevron-right").flex_none().size(px(12.)).text_color(tok::text_tertiary()))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(12.))
                        .child(match self.outer_scene().and_then(|(_, c)| self.scene_glyph(c, 18.0)) {
                            Some(glyph) => glyph.into_any_element(),
                            None => ui::icon("layers-2").flex_none().size(px(13.)).text_color(tok::text_secondary()).into_any_element(),
                        })
                        .child(div().min_w_0().truncate().when(scene, |d| d.font_weight(FontWeight::SEMIBOLD)).child(here)),
                )
                .into_any_element();
        }
        let me = cx.entity().downgrade();
        let many = p.canvases.len() > 1;
        let mut bar = div()
            .id("ed-canvas-tabs")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(36.))
            .px_2()
            .scroll_x("ed-canvas-tabs")
            .border_b_1()
            .border_color(tok::border());
        for (i, c) in p.canvases.iter().enumerate() {
            let (id, size) = (c.id, c.sequence.size);
            let on = id == self.canvas;
            let naming = self.canvas_naming.as_ref().filter(|(n, _)| *n == id).map(|(_, input)| input.clone());
            let menu_me = me.clone();
            bar = bar.child(
                div()
                    .id(("ed-canvas-tab", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .h(px(26.))
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if on { tok::text() } else { tok::text_secondary() })
                    .when(on, |d| d.bg(tok::bg_selected()))
                    .hover(|d| d.bg(tok::bg_raised()))
                    .child(glyph(size))
                    .map(|d| match naming {
                        Some(input) => d.child(div().w(px(140.)).child(TextInput::new(&input).xsmall())),
                        None => d.child(div().max_w(px(180.)).min_w_0().truncate().child(c.name.clone())).child(
                            div()
                                .font_family(crate::ui::MONO)
                                .text_color(tok::text_tertiary())
                                .child(format!("{}×{}", size.0, size.1)),
                        ),
                    })
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.click_count() == 2 {
                            this.start_renaming_canvas(id, window, cx);
                        } else {
                            this.show_canvas(id, cx);
                        }
                    }))
                    .context_menu(move |menu, _, _| {
                        let (a, b, d) = (menu_me.clone(), menu_me.clone(), menu_me.clone());
                        menu.item(PopupMenuItem::new("Rename…").icon(ui::icon("pencil")).on_click(move |_, w, cx| {
                            let _ = a.update(cx, |this, cx| this.start_renaming_canvas(id, w, cx));
                        }))
                        .item(PopupMenuItem::new("Duplicate").icon(ui::icon("copy")).on_click(move |_, _, cx| {
                            let _ = d.update(cx, |this, cx| this.duplicate_canvas(id, cx));
                        }))
                        .separator()
                        .item(
                            PopupMenuItem::new("Delete Canvas").icon(ui::icon("trash")).disabled(!many).on_click(
                                move |_, _, cx| {
                                    let _ = b.update(cx, |this, cx| this.delete_canvas(id, cx));
                                },
                            ),
                        )
                    }),
            );
        }
        let current = p.canvas(self.canvas).map(|c| c.name.clone()).unwrap_or_default();
        let add =
            Button::new("ed-canvas-add").icon(ui::icon("plus")).ghost().xsmall().tooltip("New canvas").dropdown_menu(
                move |mut menu, _, _| {
                    for (name, size) in SHAPES {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(format!("{name}  ·  {}×{}", size.0, size.1)).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| this.new_canvas(size, cx));
                            },
                        ));
                    }
                    menu = menu.separator().label(format!("Copy {current} to"));
                    for (name, size) in SHAPES {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(format!("{name}  ·  {}×{}", size.0, size.1)).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| this.open_copy_sheet(size, cx));
                            },
                        ));
                    }
                    menu
                },
            );
        // the language the canvas plays, once it's dubbed (editor/dubbing)
        bar.child(add).child(div().flex_1()).children(self.language_menu(cx)).into_any_element()
    }

    /// With nothing picked, the inspector shows the canvas: its size and frame rate (the
    /// project section), what's behind the pictures, its export preset and safe areas.
    pub(super) fn canvas_section(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let Some(seq) = self.seq() else { return body };
        let body = self.project_section(body, cx);
        let export = seq.export.unwrap_or_default();
        let preset = PRESETS.iter().position(|(_, _, s)| *s == export);
        let me = cx.entity().downgrade();
        let presets = Button::new("ed-canvas-preset")
            .label(preset.map_or("Custom", |i| PRESETS[i].0))
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                // Only what this build can make, as the Export panel offers (no ProRes on Windows).
                for (i, (name, _, settings)) in PRESETS.iter().enumerate().filter(|(_, (_, _, s))| offered_here(s)) {
                    let (me, settings) = (me.clone(), *settings);
                    menu = menu.item(PopupMenuItem::new(*name).checked(preset == Some(i)).on_click(move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| this.change(|s| s.export = Some(settings), cx));
                    }));
                }
                menu
            });
        let safe =
            seq.safe_area.map_or(0, |a| SafeArea::ALL.iter().position(|(_, x)| *x == a).map_or(0, |i| i as i32 + 1));
        let mut areas: Vec<(&'static str, i32)> = vec![("None", 0)];
        areas.extend(SafeArea::ALL.iter().enumerate().map(|(i, (name, _))| (*name, i as i32 + 1)));
        let areas = self.segmented(
            "ed-canvas-safe".into(),
            &areas,
            safe,
            |this, v, cx| this.change(|s| s.safe_area = (v > 0).then(|| SafeArea::ALL[v as usize - 1].1), cx),
            cx,
        );
        body.child(self.background_section(cx))
            .child(label("EXPORT"))
            .child(presets)
            .child(label("SAFE AREAS"))
            .child(areas)
    }
}
