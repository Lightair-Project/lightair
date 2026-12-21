//! The Hierarchy (docs/07-scenes-objects-canvas.md, "Hierarchy"): the scene's objects as a tree.
//! Empties hold other objects, any object can hold more, and rows drag above, below or into one
//! another. The list shows the front first, a parent above the objects it holds.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Clip, Command, Id, Object, Layout, Workspace, Scene};

use super::StudioWindow;
use super::assets::DraggedAsset;
use crate::rows::{DraggedRow, RowTarget};
use crate::ui::motion::{self, Curve, Eased, EasedMap};
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// Where a dragged row lands relative to the row under the pointer.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum TreeDrop {
    /// In front of it (above it in the list), beside it.
    Above,
    /// Inside it, in front of what it holds.
    Into,
    /// Behind it (below it in the list), beside it.
    Below,
}

const ROW: f32 = 30.0;
const INDENT: f32 = 14.0;

/// The rows to show, front first: (object, depth, holds objects).
#[cfg_attr(not(test), allow(dead_code))]
fn rows<'a>(scene: &'a Scene, collapsed: &HashSet<Id>) -> Vec<(&'a Object, usize, bool)> {
    let mut fold = |id| if collapsed.contains(&id) { 0.0 } else { 1.0 };
    folding_rows(scene, &mut fold).into_iter().map(|(o, d, h, _)| (o, d, h)).collect()
}

/// [`rows`] with how far each is shown: a group still folding or unfolding keeps its rows, shown
/// as far as `fold` says (0 folded, 1 open).
fn folding_rows<'a>(scene: &'a Scene, fold: &mut dyn FnMut(Id) -> f32) -> Vec<(&'a Object, usize, bool, f32)> {
    fn visit<'a>(
        children: &HashMap<Option<Id>, Vec<&'a Object>>,
        parent: Option<Id>,
        depth: usize,
        shown: f32,
        fold: &mut dyn FnMut(Id) -> f32,
        out: &mut Vec<(&'a Object, usize, bool, f32)>,
    ) {
        let Some(kids) = children.get(&parent) else { return };
        for k in kids.iter().rev() {
            let holds = children.contains_key(&Some(k.id));
            out.push((k, depth, holds, shown));
            if holds {
                let open = fold(k.id);
                if open > 0.0 {
                    visit(children, Some(k.id), depth + 1, shown * open, fold, out);
                }
            }
        }
    }
    // each object's children, in the scene's order (looked up once, not per row)
    let mut children: HashMap<Option<Id>, Vec<&'a Object>> = HashMap::new();
    for o in &scene.objects {
        children.entry(o.parent).or_default().push(o);
    }
    let mut out = Vec::new();
    visit(&children, None, 0, 1.0, fold, &mut out);
    out
}

/// A row whose object was just removed, shrinking away where it was.
pub(super) struct TreeGhost {
    id: Id,
    /// The row it was below (`None`: the first).
    after: Option<Id>,
    depth: usize,
    name: SharedString,
    icon: &'static str,
    shown: Eased,
}

/// What the Hierarchy showed last frame, so rows added or removed since ease in or out.
#[derive(Default)]
pub(super) struct TreeMotion {
    scene: Option<Id>,
    /// Every object the scene had.
    known: HashSet<Id>,
    /// The rows shown, in order: (object, depth, name, icon).
    last: Vec<(Id, usize, SharedString, &'static str)>,
    /// Groups folding (0) or unfolding (1).
    folds: EasedMap<Id>,
    /// Rows coming in.
    added: EasedMap<Id>,
    ghosts: Vec<TreeGhost>,
}

/// The command for dropping `object` at `zone` of `target` (`None`: below everything, at the
/// top level, behind the rest). `None` when it would go nowhere or inside itself.
pub(super) fn drop_command(
    scene: &Scene,
    object: Id,
    target: Option<(Id, TreeDrop)>,
    collapsed: &HashSet<Id>,
) -> Option<Command> {
    let (parent, index) = match target {
        None => (None, Some(0)),
        Some((t, zone)) => {
            if t == object || scene.is_under(t, object) {
                return None;
            }
            let t_object = scene.object(t)?;
            // Siblings without the dragged object: indices as they'll be once it's lifted out.
            let siblings: Vec<Id> = scene.children(t_object.parent).map(|l| l.id).filter(|id| *id != object).collect();
            let at = siblings.iter().position(|id| *id == t)?;
            let open_parent = scene.children(Some(t)).next().is_some() && !collapsed.contains(&t);
            match zone {
                TreeDrop::Into => (Some(t), None),
                // Right under an open parent's row: its first (frontmost) child.
                TreeDrop::Below if open_parent => (Some(t), None),
                TreeDrop::Above => (t_object.parent, Some(at + 1)),
                TreeDrop::Below => (t_object.parent, Some(at)),
            }
        }
    };
    Some(Command::ReparentObject { scene: scene.id, object, parent, index })
}

impl StudioWindow {
    pub(super) fn hierarchy_panel(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let canvas = self.canvas_id(workspace);
        let scene = studio.selected_scene.and_then(|id| workspace.scene(id)).cloned();
        let selection = studio.selection();
        let col = div().flex().flex_col().size_full().pt_1();
        let Some(scene) = scene else {
            return col.child(div().px_3().text_color(tok::text_tertiary()).child("No scene selected"));
        };
        let scene_id = scene.id;
        let dragging = cx.has_active_drag();
        let hint = self.tree_drop.filter(|_| dragging);
        let now = Instant::now();
        let mut tm = self.tree_motion.borrow_mut();
        let tm = &mut *tm;
        let same_scene = tm.scene == Some(scene_id);
        if !same_scene {
            // another scene: its rows as they are
            tm.scene = Some(scene_id);
            tm.known = scene.objects.iter().map(|o| o.id).collect();
            tm.last.clear();
            tm.folds.clear();
            tm.added.clear();
            tm.ghosts.clear();
        }
        let list = {
            let (collapsed, folds) = (&self.collapsed_objects, &mut tm.folds);
            folding_rows(&scene, &mut |id| folds.toward(id, if collapsed.contains(&id) { 0.0 } else { 1.0 }, now))
        };
        if same_scene {
            // objects new to the scene grow in; rows whose object is gone shrink away
            for (object, ..) in &list {
                if !tm.known.contains(&object.id) {
                    tm.added.jump(object.id, 0.0);
                    tm.added.toward(object.id, 1.0, now);
                }
            }
            let ids: HashSet<Id> = scene.objects.iter().map(|o| o.id).collect();
            let mut after = None;
            for (id, depth, name, icon) in &tm.last {
                if !ids.contains(id) && !tm.ghosts.iter().any(|g| g.id == *id) {
                    let mut shown = Eased::new(1.0).with(motion::FAST, Curve::Out);
                    shown.toward(0.0, now);
                    tm.ghosts.push(TreeGhost { id: *id, after, depth: *depth, name: name.clone(), icon, shown });
                }
                after = Some(*id);
            }
            tm.known = ids;
        }
        tm.ghosts.retain(|g| g.shown.moving(now));
        tm.added.retain(|_, e| e.moving(now));
        if tm.folds.moving(now) || tm.added.moving(now) || !tm.ghosts.is_empty() {
            self.motion_frame.set(true);
        }
        // the rows' order, for ⇧-click runs
        let order: std::sync::Arc<Vec<Id>> = std::sync::Arc::new(list.iter().map(|(l, ..)| l.id).collect());
        let shell = cx.entity().downgrade();
        let mut items = Vec::new();
        let ghost = |g: &TreeGhost| {
            let f = g.shown.value(now);
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(ROW * f))
                .opacity(f)
                .overflow_hidden()
                .mx_1()
                .pl(px(6.0 + g.depth as f32 * INDENT + 14.0 + 6.0))
                .child(ui::icon(g.icon).size(px(14.)).text_color(tok::text_secondary()))
                .child(div().min_w_0().truncate().text_size(px(13.)).text_color(tok::text()).child(g.name.clone()))
                .into_any_element()
        };
        items.extend(tm.ghosts.iter().filter(|g| g.after.is_none()).map(ghost));
        let mut last = Vec::with_capacity(list.len());
        // (shown, locked) by row, worked out from the row's parent (listed before it)
        let mut chain: HashMap<Id, (bool, bool)> = HashMap::with_capacity(list.len());
        for (i, (object, depth, holds, reveal)) in list.into_iter().enumerate() {
            // how far the row is shown: its group folding, or the object just added
            let reveal = reveal * tm.added.get(&object.id).map_or(1.0, |e| e.value(now));
            let id = object.id;
            let kind = object.source.and_then(|i| workspace.sources.get(&i)).map(|i| i.kind.clone()).unwrap_or_default();
            let prefab = object.prefab.is_some();
            let icon = if prefab {
                "package"
            } else if object.is_empty() {
                "box"
            } else {
                crate::piair::icon_for(object.source.and_then(|i| workspace.sources.get(&i)).map(|s| &**s), &kind)
            };
            let own_visible = object.layouts.get(&canvas).is_some_and(|l| l.visible);
            let (parent_shown, parent_locked) = match object.parent {
                None => (true, false),
                Some(p) => chain.get(&p).copied().unwrap_or_else(|| (scene.shown(p, canvas), scene.locked(p))),
            };
            let shown = own_visible && parent_shown;
            let locked = object.locked;
            let inherited_lock = !locked && parent_locked;
            chain.insert(id, (shown, locked || parent_locked));
            let is_sel = selection.contains(&id);
            let target = RowTarget::Object { scene: scene_id, object: id };
            let dragged = DraggedRow { target, name: object.name.clone().into(), icon };
            let name = object.name.clone();
            let collapsed = self.collapsed_objects.contains(&id);
            let open =
                if holds { tm.folds.get(&id).map_or(if collapsed { 0.0 } else { 1.0 }, |e| e.value(now)) } else { 0.0 };
            let zone = hint.filter(|(t, _)| *t == id).map(|(_, z)| z);
            // a guest's row has their state under the name
            let guest = object.source.and_then(|s| workspace.sources.get(&s)).filter(|s| s.kind == super::guests::KIND).cloned();
            let row_h = if guest.is_some() { super::guests::ROW_H } else { ROW };
            // Prefab instances' names in the accent colour, as in Unity.
            let text = match (shown, prefab) {
                (false, _) => tok::text_tertiary(),
                (true, true) => tok::prefab(),
                (true, false) => tok::text(),
            };
            let row = div()
                .id(("tree", i))
                .relative()
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(row_h * reveal))
                .when(reveal < 1.0, |d| d.opacity(reveal).overflow_hidden())
                .mx_1()
                .pr_1()
                .pl(px(6.0 + depth as f32 * INDENT))
                .rounded(px(5.))
                .cursor_pointer()
                .when(is_sel, |d| d.bg(tok::bg_selected()))
                .when(!is_sel, |d| d.hover(|d| d.bg(tok::bg_raised())))
                .when(zone == Some(TreeDrop::Into), |d| d.border_1().border_color(tok::accent_primary()))
                .on_click({
                    let order = order.clone();
                    cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    let m = ev.modifiers();
                    // ⌘: add or take away; ⇧: the run of rows from the one picked to this one
                    if m.platform || m.control {
                        this.toggle_selected(id, cx);
                        return;
                    }
                    if m.shift {
                        let anchor = this.studio.read(cx).selected_object;
                        match anchor.and_then(|a| order.iter().position(|x| *x == a)).zip(order.iter().position(|x| *x == id)) {
                            Some((a, b)) => {
                                let run: Vec<Id> = order[a.min(b)..=a.max(b)].to_vec();
                                this.studio.update(cx, |s, cx| {
                                    for l in run {
                                        s.add_selected(l);
                                    }
                                    cx.notify();
                                });
                            }
                            None => this.toggle_selected(id, cx),
                        }
                        return;
                    }
                    this.select_object(Some(id), cx);
                    if ev.click_count() == 2 {
                        this.start_rename(target, &name, window, cx);
                    }
                })
                })
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.row_right_down(id, cx)))
                .on_drag(dragged, |row, _, _, cx| cx.new(|_| row.clone()))
                .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<DraggedRow>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) {
                        return;
                    }
                    let f = (ev.event.position.y - ev.bounds.origin.y) / ev.bounds.size.height;
                    let zone = if f < 0.28 {
                        TreeDrop::Above
                    } else if f > 0.72 {
                        TreeDrop::Below
                    } else {
                        TreeDrop::Into
                    };
                    if this.tree_drop != Some((id, zone)) {
                        this.tree_drop = Some((id, zone));
                        cx.notify();
                    }
                }))
                .on_drop(cx.listener(move |this, row: &DraggedRow, _, cx| {
                    let zone = this.tree_drop.filter(|(t, _)| *t == id).map_or(TreeDrop::Into, |(_, z)| z);
                    this.tree_drop = None;
                    this.drop_on_tree(row, Some((id, zone)), cx);
                }))
                // Assets dropped here: placed above, below or into this row.
                .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<DraggedAsset>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) {
                        return;
                    }
                    let f = (ev.event.position.y - ev.bounds.origin.y) / ev.bounds.size.height;
                    let zone = if f < 0.28 {
                        TreeDrop::Above
                    } else if f > 0.72 {
                        TreeDrop::Below
                    } else {
                        TreeDrop::Into
                    };
                    if this.tree_drop != Some((id, zone)) {
                        this.tree_drop = Some((id, zone));
                        cx.notify();
                    }
                }))
                .on_drop(cx.listener(move |this, a: &DraggedAsset, _, cx| {
                    let zone = this.tree_drop.filter(|(t, _)| *t == id).map_or(TreeDrop::Into, |(_, z)| z);
                    this.tree_drop = None;
                    this.drop_asset_on_tree(&a.0, Some((id, zone)), cx);
                }))
                // Files from Finder: the same three places, as their assets would go.
                .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) {
                        return;
                    }
                    let f = (ev.event.position.y - ev.bounds.origin.y) / ev.bounds.size.height;
                    let zone = if f < 0.28 {
                        TreeDrop::Above
                    } else if f > 0.72 {
                        TreeDrop::Below
                    } else {
                        TreeDrop::Into
                    };
                    let count = ev.drag(cx).paths().len();
                    this.file_drag = Some((count, std::time::Instant::now()));
                    if this.tree_drop != Some((id, zone)) {
                        this.tree_drop = Some((id, zone));
                        cx.notify();
                    }
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    let zone = this.tree_drop.filter(|(t, _)| *t == id).map_or(TreeDrop::Into, |(_, z)| z);
                    this.tree_drop = None;
                    this.file_drag = None;
                    this.drop_files(paths.paths(), super::file_drop::DropTo::Tree(Some((id, zone))), window, cx);
                }))
                // Fold arrow, or room for one.
                .child(div().id(("fold", i)).size(px(14.)).flex().items_center().justify_center().when(holds, |d| {
                    d.child(ui::disclosure(open).size(px(12.)).text_color(tok::text_tertiary())).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.collapsed_objects.remove(&id) {
                                this.collapsed_objects.insert(id);
                            }
                            cx.notify();
                        },
                    ))
                }))
                .child(ui::icon(icon).size(px(14.)).text_color(match (shown, prefab) {
                    (false, _) => tok::text_tertiary(),
                    (true, true) => tok::prefab(),
                    (true, false) => tok::text_secondary(),
                }))
                .child(match &guest {
                    Some(g) => super::guests::row_label(self.row_label(target, &object.name, text), g),
                    None => self.row_label(target, &object.name, text),
                })
                .when(object.source.is_some_and(|s| super::cant_read::blocked(s).is_some()), |d| {
                    d.child(super::cant_read::row_warning(i))
                })
                .when_some(guest.as_deref(), |d, s| d.child(super::guests::row_marks(s, i)))
                .child(
                    ui::icon_button(
                        ("lock", i),
                        if locked || inherited_lock { "lock" } else { "lock-open" },
                        if locked { tok::text() } else { tok::text_tertiary() },
                    )
                    .when(!locked && !is_sel, |d| d.opacity(if inherited_lock { 0.5 } else { 0.0 }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.exec(Command::SetObjectLocked { scene: scene_id, object: id, locked: !locked }, cx)
                    })),
                )
                .child(
                    ui::icon_button(
                        ("eye", i),
                        if own_visible { "eye" } else { "eye-off" },
                        if own_visible { tok::text_secondary() } else { tok::text_tertiary() },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.exec(
                            Command::SetObjectVisible { scene: scene_id, object: id, canvas, visible: !own_visible },
                            cx,
                        )
                    })),
                )
                // Several files from Finder over this row: how many.
                .when_some(
                    self.file_drag
                        .filter(|(n, t)| *n > 1 && t.elapsed() < std::time::Duration::from_millis(400) && zone.is_some()),
                    |d, (n, _)| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(44.))
                                .top(px(3.))
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(tok::accent_primary())
                                .text_size(px(10.))
                                .text_color(gpui_kit::white())
                                .child(format!("{n} files")),
                        )
                    },
                )
                // Drop line: above or below this row, indented to where the object would land.
                .when_some(zone.filter(|z| *z != TreeDrop::Into), |d, z| {
                    let line = div()
                        .absolute()
                        .left(px(6.0 + depth as f32 * INDENT))
                        .right_1()
                        .h(px(2.))
                        .rounded_full()
                        .bg(tok::accent_primary());
                    d.child(if z == TreeDrop::Above { line.top(px(-1.)) } else { line.bottom(px(-1.)) })
                })
                .context_menu({
                    let shell = shell.clone();
                    move |m, window, cx| super::menus::object_menu(m, &shell, window, cx)
                });
            items.push(row.into_any_element());
            last.push((id, depth, SharedString::from(object.name.clone()), icon));
            items.extend(tm.ghosts.iter().filter(|g| g.after == Some(id)).map(ghost));
        }
        // ghosts whose row above went too
        items.extend(
            tm.ghosts.iter().filter(|g| g.after.is_some_and(|a| !last.iter().any(|(id, ..)| *id == a))).map(ghost),
        );
        tm.last = last;
        let empty_scene = scene.objects.is_empty();
        col.child(div()
                .id("hierarchy-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .scroll_y("hierarchy-scroll")
                .children(items)
                .when(empty_scene, |d| {
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_size(px(12.))
                            .text_color(tok::text_tertiary())
                            .child("Empty scene — add an object with +"),
                    )
                })
                // Below the rows: to the top level, at the back.
                .child(
                    div()
                        .id("tree-end")
                        .flex_1()
                        .min_h(px(24.))
                        .drag_over::<DraggedRow>(|s, _, _, _| s.bg(tok::bg_raised()))
                        .on_click(cx.listener(|this, _, _, cx| this.select_object(None, cx)))
                        .on_drop(cx.listener(move |this, row: &DraggedRow, _, cx| {
                            this.tree_drop = None;
                            this.drop_on_tree(row, None, cx);
                        }))
                        .drag_over::<DraggedAsset>(|s, _, _, _| s.bg(tok::bg_raised()))
                        .on_drop(cx.listener(|this, a: &DraggedAsset, _, cx| {
                            this.tree_drop = None;
                            this.drop_asset_on_tree(&a.0, None, cx);
                        }))
                        .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(tok::bg_raised()))
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                            this.tree_drop = None;
                            this.file_drag = None;
                            this.drop_files(paths.paths(), super::file_drop::DropTo::Tree(None), window, cx);
                        }))
                        .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.select_object(None, cx)))
                        .context_menu({
                            let shell = shell.clone();
                            move |m, _, cx| super::menus::blank_menu(m, &shell, cx)
                        }),
                ))
    }

    fn drop_on_tree(&mut self, row: &DraggedRow, target: Option<(Id, TreeDrop)>, cx: &mut Context<Self>) {
        let RowTarget::Object { scene, object } = row.target else { return };
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(sc) = workspace.scene(scene) else { return };
        if let Some(cmd) = drop_command(sc, object, target, &self.collapsed_objects) {
            // Show where it went.
            if let Some((parent, TreeDrop::Into)) = target {
                self.collapsed_objects.remove(&parent);
            }
            self.exec(cmd, cx);
        }
    }

    /// The Inspector for an empty: where its pivot is, how it turns and scales what it holds.
    pub(super) fn empty_inspector(
        &self,
        scene: &Scene,
        object: &Object,
        canvas: &lightair_model::Canvas,
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lo = object.layouts.get(&canvas.id).copied().unwrap_or(Layout::boxed(0., 0., 0., 0.));
        let (sid, lid, fid) = (scene.id, object.id, canvas.id);
        let set = move |f: &dyn Fn(&mut Layout)| {
            let mut l = lo;
            f(&mut l);
            Command::SetLayout { scene: sid, object: lid, canvas: fid, layout: l }
        };
        // what it holds: the run under it in the list
        let count = scene.subtree(lid).map_or(0, |r| r.len().saturating_sub(1));
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .py_2()
            .child(ui::icon("box").size(px(16.)).text_color(tok::text_secondary()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(object.name.clone()),
            )
            .child(ui::icon_button("delete-empty", "trash", tok::text_secondary()).on_click(
                cx.listener(move |this, _, _, cx| this.exec(Command::RemoveObject { scene: sid, object: lid }, cx)),
            ));
        let scale = |l: &mut Layout, by: f32| {
            l.scale_x = (l.scale_x * by).clamp(0.05, 20.0);
            l.scale_y = (l.scale_y * by).clamp(0.05, 20.0);
        };
        let at = move |f: fn(&mut Layout, f32)| {
            move |v: f32| {
                let mut l = lo;
                f(&mut l, v);
                set(&|m| *m = l)
            }
        };
        let letter = |text: &'static str| div().w(px(10.)).child(text).into_any_element();
        let grid = div()
            .grid()
            .grid_cols(2)
            .gap_1()
            .child(self.number("ex", letter("X"), lo.x, "", 1.0, at(|l, v| l.x = v), cx))
            .child(self.number("ey", letter("Y"), lo.y, "", 1.0, at(|l, v| l.y = v), cx))
            .child(self.number(
                "er",
                ui::icon("rotate-cw").size(px(11.)).into_any_element(),
                lo.rotation,
                "°",
                0.5,
                at(|l, v| l.rotation = v),
                cx,
            ))
            .child(self.field(
                "es",
                "%",
                if (lo.scale_x - lo.scale_y).abs() < 0.001 {
                    format!("{:.0}", lo.scale_x * 100.0)
                } else {
                    format!("{:.0}×{:.0}", lo.scale_x * 100.0, lo.scale_y * 100.0)
                },
                set(&|l| scale(l, 1.0 / 1.1)),
                set(&|l| scale(l, 1.1)),
                cx,
            ));
        let reset = set(&|l| {
            l.rotation = 0.0;
            l.scale_x = 1.0;
            l.scale_y = 1.0;
        });
        let transform = self
            .section(
                "Transform",
                Some(
                    Button::new("empty-reset")
                        .label("Reset")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| this.exec(reset.clone(), cx)))
                        .into_any_element(),
                ),
                cx,
            )
            .child(grid)
            .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!(
                "Holds {count} object{}. Moving, turning or scaling it carries them.",
                if count == 1 { "" } else { "s" }
            )));
        let actions = div()
            .flex()
            .gap_1()
            .child(
                Button::new("empty-child")
                    .label("Add empty inside")
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(move |this, _, window, cx| this.create_empty(Some(lid), window, cx))),
            )
            .when(count > 0, |d| {
                d.child(
                    Button::new("empty-ungroup")
                        .label("Ungroup")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| this.ungroup_selection(cx))),
                )
            });
        body.child(header).child(transform).child(actions).into_any_element()
    }

    // ------------------------------------------------------------ copy, paste, duplicate

    /// The selected objects (with what's under them) as a clip, also put on the clipboard.
    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) -> Option<Clip> {
        let studio = self.studio.read(cx);
        let clip = Clip::copy(studio.workspace(), studio.selected_scene?, &studio.selection())?;
        cx.write_to_clipboard(ClipboardItem::new_string(clip.to_text()));
        Some(clip)
    }

    pub(super) fn cut_selection(&mut self, cx: &mut Context<Self>) {
        if self.copy_selection(cx).is_some() {
            self.delete_selection(cx);
        }
    }

    /// Pastes the clipboard's objects next to the selection (in front of it, beside it), or at
    /// the front of the scene.
    pub(super) fn paste_objects(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = cx.read_from_clipboard().and_then(|c| c.text()).and_then(|t| Clip::from_text(&t)) else {
            return;
        };
        self.place_clip(&clip, "Paste", cx);
    }

    /// Copies the selection in place, in front of it (⌘D), leaving the clipboard alone.
    pub(super) fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let Some(scene) = studio.selected_scene else { return };
        let Some(clip) = Clip::copy(studio.workspace(), scene, &studio.selection()) else { return };
        self.place_clip(&clip, "Duplicate", cx);
    }

    fn place_clip(&mut self, clip: &Clip, label: &str, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) else { return };
        // Beside the frontmost selected object, in front of it.
        let selection = studio.selection();
        let anchor = scene.objects.iter().rev().find(|l| selection.contains(&l.id));
        let (parent, index) = match anchor {
            Some(a) => {
                let siblings: Vec<Id> = scene.children(a.parent).map(|l| l.id).collect();
                (a.parent, siblings.iter().position(|s| *s == a.id).map(|i| i + 1))
            }
            None => (None, None),
        };
        let (commands, roots) = clip.paste(&workspace, scene.id, parent, index);
        if commands.is_empty() {
            return;
        }
        let n = roots.len();
        let label = if n == 1 { label.to_string() } else { format!("{label} {n} objects") };
        self.exec(Command::Batch { label, commands }, cx);
        self.studio.update(cx, |s, cx| {
            s.selected_object = roots.first().copied();
            s.also_selected = roots.iter().skip(1).copied().collect();
            cx.notify();
        });
    }

    /// A new empty, inside `parent` (or at the top level, at the canvas centre), selected and
    /// ready to rename.
    pub(super) fn create_empty(&mut self, parent: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) else { return };
        // At the parent's pivot, or the middle of each canvas.
        let at: Vec<(Id, (f32, f32))> = workspace
            .canvases
            .iter()
            .map(|f| (f.id, if parent.is_some() { (0.0, 0.0) } else { (f.width as f32 / 2.0, f.height as f32 / 2.0) }))
            .collect();
        let mut object = Object::empty("Empty", at);
        object.parent = parent;
        let (id, scene_id) = (object.id, scene.id);
        if let Some(p) = parent {
            self.collapsed_objects.remove(&p);
        }
        self.exec(Command::AddObject { scene: scene_id, object, index: None }, cx);
        self.select_object(Some(id), cx);
        self.start_rename(RowTarget::Object { scene: scene_id, object: id }, "Empty", window, cx);
    }

    /// Puts the selected objects in a new empty at the middle of their box (⌘G).
    pub(super) fn group_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) else { return };
        // Outermost selected objects, back to front as they're stored.
        let selection = studio.selection();
        let picked: Vec<&Object> = scene
            .objects
            .iter()
            .filter(|l| selection.contains(&l.id) && !selection.iter().any(|a| scene.is_under(l.id, *a)))
            .collect();
        if picked.is_empty() {
            return;
        }
        // Their shared parent, if they have one; otherwise the top level.
        let parent = picked[0].parent.filter(|p| picked.iter().all(|l| l.parent == Some(*p)));
        // The pivot: the middle of their frames, per canvas, in the parent's space.
        let mut layouts = Vec::new();
        for f in &workspace.canvases {
            let frames: Vec<Layout> = picked.iter().filter_map(|l| self.frame_of(scene, l, f.id)).collect();
            let Some((x0, y0, x1, y1)) = frames
                .iter()
                .map(crate::geometry::bounds)
                .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
            else {
                continue;
            };
            let Some(frame) = scene.frame_of(parent, f.id) else { continue };
            let (px_, py_) = frame.unapply(((x0 + x1) / 2.0, (y0 + y1) / 2.0));
            layouts.push((f.id, (px_, py_)));
        }
        let mut group = Object::empty("Group", layouts);
        group.parent = parent;
        let gid = group.id;
        // In front of the frontmost picked object, among the parent's children.
        let siblings: Vec<Id> = scene.children(parent).map(|l| l.id).collect();
        let front = picked.iter().filter_map(|l| siblings.iter().position(|s| *s == l.id)).max();
        let mut commands = vec![Command::AddObject { scene: scene.id, object: group, index: front.map(|i| i + 1) }];
        commands.extend(picked.iter().map(|l| Command::ReparentObject {
            scene: scene.id,
            object: l.id,
            parent: Some(gid),
            index: None,
        }));
        let scene_id = scene.id;
        self.exec(Command::Batch { label: "Group objects".into(), commands }, cx);
        self.select_object(Some(gid), cx);
        self.start_rename(RowTarget::Object { scene: scene_id, object: gid }, "Group", window, cx);
    }

    /// Takes the objects out of the selected empty and removes it (⇧⌘G). Objects that aren't
    /// empties keep what they hold.
    pub(super) fn ungroup_selection(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) else { return };
        let mut commands = Vec::new();
        let mut freed = Vec::new();
        for id in studio.selection() {
            let Some(group) = scene.object(id).filter(|l| l.is_empty()) else { continue };
            let siblings: Vec<Id> = scene.children(group.parent).map(|l| l.id).collect();
            let at = siblings.iter().position(|s| *s == id).unwrap_or(0);
            // Back to front, each in turn in front of the last, where the empty was.
            for (k, child) in scene.children(Some(id)).enumerate() {
                commands.push(Command::ReparentObject {
                    scene: scene.id,
                    object: child.id,
                    parent: group.parent,
                    index: Some(at + 1 + k),
                });
                freed.push(child.id);
            }
            commands.push(Command::RemoveObject { scene: scene.id, object: id });
        }
        if commands.is_empty() {
            return;
        }
        self.exec(Command::Batch { label: "Ungroup".into(), commands }, cx);
        self.studio.update(cx, |s, cx| {
            s.selected_object = freed.first().copied();
            s.also_selected = freed.iter().skip(1).copied().collect();
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{TreeDrop, drop_command, folding_rows, rows};
    use lightair_model::{Command, Document, Id, Source, Object, Layout, Workspace, Scene};

    /// Back, Group{A, B}, Front — built through commands like the app does.
    fn scene() -> (Document, Id, [Id; 5]) {
        let mut doc = Document::new(Workspace::new("T"));
        let f = doc.workspace().primary_canvas().id;
        let source = Source::new("I", "color_source_v3", serde_json::json!({}));
        let iid = source.id;
        doc.apply(&Command::AddSource { source }).unwrap();
        let sc = Scene::new("S");
        let sid = sc.id;
        doc.apply(&Command::AddScene { scene: sc, index: None }).unwrap();
        let pic = |n: &str| Object::new(n, iid, [(f, Layout::boxed(0., 0., 10., 10.))]);
        let back = pic("Back");
        let group = Object::empty("Group", [(f, (0., 0.))]);
        let a = pic("A").under(group.id);
        let b = pic("B").under(group.id);
        let front = pic("Front");
        let ids = [back.id, group.id, a.id, b.id, front.id];
        for l in [back, group, a, b, front] {
            doc.apply(&Command::AddObject { scene: sid, object: l, index: None }).unwrap();
        }
        (doc, sid, ids)
    }

    fn names(doc: &Document, sid: Id) -> Vec<String> {
        doc.workspace().scene(sid).unwrap().objects.iter().map(|l| l.name.clone()).collect()
    }

    #[test]
    fn rows_show_the_front_first_with_children_under_their_parent() {
        let (doc, sid, [_, group, ..]) = scene();
        let sc = doc.workspace().scene(sid).unwrap();
        let shown = |c: &HashSet<Id>| {
            rows(sc, c).iter().map(|(l, d, _)| format!("{}{}", " ".repeat(*d), l.name)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&HashSet::new()), ["Front", "Group", " B", " A", "Back"]);
        assert_eq!(shown(&HashSet::from([group])), ["Front", "Group", "Back"]);
    }

    /// Outer{Inner{X}}, with each group's fold value given by name.
    #[test]
    fn folding_rows_hide_a_folded_group_and_scale_the_reveal_through_nested_groups() {
        let mut doc = Document::new(Workspace::new("T"));
        let f = doc.workspace().primary_canvas().id;
        let source = Source::new("I", "color_source_v3", serde_json::json!({}));
        let iid = source.id;
        doc.apply(&Command::AddSource { source }).unwrap();
        let sc = Scene::new("S");
        let sid = sc.id;
        doc.apply(&Command::AddScene { scene: sc, index: None }).unwrap();
        let outer = Object::empty("Outer", [(f, (0., 0.))]);
        let inner = Object::empty("Inner", [(f, (0., 0.))]).under(outer.id);
        let x = Object::new("X", iid, [(f, Layout::boxed(0., 0., 10., 10.))]).under(inner.id);
        let (o, i) = (outer.id, inner.id);
        for l in [outer, inner, x] {
            doc.apply(&Command::AddObject { scene: sid, object: l, index: None }).unwrap();
        }
        let sc = doc.workspace().scene(sid).unwrap();
        let shown = |outer_fold: f32, inner_fold: f32| {
            let mut fold = |id| if id == o { outer_fold } else if id == i { inner_fold } else { 1.0 };
            folding_rows(sc, &mut fold).iter().map(|(l, _, _, s)| (l.name.clone(), *s)).collect::<Vec<_>>()
        };
        let names = |rows: Vec<(String, f32)>| rows.into_iter().map(|r| r.0).collect::<Vec<_>>();
        assert_eq!(names(shown(0.0, 1.0)), ["Outer"]);
        assert_eq!(names(shown(1.0, 0.0)), ["Outer", "Inner"]);
        assert_eq!(shown(1.0, 1.0), [("Outer".into(), 1.0), ("Inner".into(), 1.0), ("X".into(), 1.0)]);
        assert_eq!(shown(0.5, 0.5), [("Outer".into(), 1.0), ("Inner".into(), 0.5), ("X".into(), 0.25)]);
    }

    #[test]
    fn drops_land_above_below_and_into() {
        let (mut doc, sid, [back, group, a, b, front]) = scene();
        let none = HashSet::new();
        let drop = |doc: &mut Document, object: Id, target: Option<(Id, TreeDrop)>| {
            let sc = doc.workspace().scene(sid).unwrap().clone();
            let cmd = drop_command(&sc, object, target, &none).expect("a move");
            doc.apply(&cmd).unwrap();
            assert!(doc.workspace().scene(sid).unwrap().is_well_formed());
        };
        // Front above B (in front of B, inside the group).
        drop(&mut doc, front, Some((b, TreeDrop::Above)));
        assert_eq!(names(&doc, sid), ["Back", "Group", "A", "B", "Front"]);
        assert_eq!(doc.workspace().scene(sid).unwrap().object(front).unwrap().parent, Some(group));
        // Back below A (behind A, inside the group).
        drop(&mut doc, back, Some((a, TreeDrop::Below)));
        assert_eq!(names(&doc, sid), ["Group", "Back", "A", "B", "Front"]);
        // A into B.
        drop(&mut doc, a, Some((b, TreeDrop::Into)));
        assert_eq!(names(&doc, sid), ["Group", "Back", "B", "A", "Front"]);
        // Just below the open group's row: its frontmost child.
        drop(&mut doc, back, Some((group, TreeDrop::Below)));
        assert_eq!(names(&doc, sid), ["Group", "B", "A", "Front", "Back"]);
        // Into empty space: the top level, at the back.
        drop(&mut doc, front, None);
        assert_eq!(names(&doc, sid), ["Front", "Group", "B", "A", "Back"]);
    }

    #[test]
    fn a_object_cant_be_dropped_into_itself() {
        let (doc, sid, [_, group, a, ..]) = scene();
        let sc = doc.workspace().scene(sid).unwrap();
        assert!(drop_command(sc, group, Some((a, TreeDrop::Into)), &HashSet::new()).is_none());
        assert!(drop_command(sc, group, Some((group, TreeDrop::Above)), &HashSet::new()).is_none());
    }
}
