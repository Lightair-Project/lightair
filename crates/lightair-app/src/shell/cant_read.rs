//! Studio's "Can't read this file" (docs/plans/cant-read.md): a media source whose file
//! can't be played gets a ⚠ on its layer row, a dashed box with its name on the editing canvas
//! (never on program, recordings or streams: the engine draws nothing for it), and a line with
//! the reason (and an ⓘ saying what to do) under its File field. The wording is
//! `crate::cant_read`, the Editor's too; the reason is the host's `media_source::cant_read`.
//! Nothing here asks for frames: it reads the host's notes whenever the window is drawn anyway.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::media_source::{self, CantRead};
use lightair_model::{Id, Scene, Workspace};

use super::StudioWindow;
use crate::cant_read::{Described, describe_source};
use crate::geometry as geo;
use crate::ui::{self, tok};

/// What the layer row's ⚠ says (also its label for screen readers).
pub(super) const ROW_LABEL: &str = "Can't read its file";

/// Why `source`'s file can't be played at all; `None` while it plays (a damaged file that still
/// plays is only mentioned in the Inspector).
pub(super) fn blocked(source: Id) -> Option<CantRead> {
    media_source::cant_read(source).filter(|w| !w.plays())
}

/// Every source with a note about its file, in id order: what changed is what to redraw.
pub(super) fn noted(workspace: &Workspace) -> Vec<(Id, CantRead)> {
    let mut all: Vec<_> =
        workspace.sources.keys().filter_map(|id| media_source::cant_read(*id).map(|w| (*id, w))).collect();
    all.sort_by_key(|(id, _)| *id);
    all
}

/// The ⚠ beside a layer's name, with its tooltip.
pub(super) fn row_warning(i: usize) -> impl IntoElement {
    div()
        .id(("cant-read", i))
        .flex_none()
        .child(ui::icon("triangle-alert").size(px(14.)).text_color(tok::error()))
        .tooltip(ui::tip(ROW_LABEL))
}

/// The Inspector's line under a file: the reason, and an ⓘ with what to do.
pub(super) fn reason_line(id: impl Into<ElementId>, why: &Described, warn: bool) -> impl IntoElement {
    let id: ElementId = id.into();
    div()
        .flex()
        .items_start()
        .gap_1p5()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(if warn { tok::error() } else { tok::text_secondary() })
                .child(why.line.clone()),
        )
        .child(ui::info(id, why.tip.clone()))
}

type Segment = ((f32, f32), (f32, f32));

/// A line along `from`..`to` in dashes.
fn dashed(path: &mut Vec<Segment>, from: (f32, f32), to: (f32, f32)) {
    const DASH: f32 = 7.0;
    const GAP: f32 = 5.0;
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let mut at = 0.0;
    while at < len {
        let end = (at + DASH).min(len);
        path.push(((from.0 + ux * at, from.1 + uy * at), (from.0 + ux * end, from.1 + uy * end)));
        at += DASH + GAP;
    }
}

impl StudioWindow {
    /// The editing canvas's boxes for sources that can't be read: dashed, each with "Can't read
    /// <file>" inside its top left. `lx`, `ly` and `s` place canvas units on the stage.
    pub(super) fn cant_read_boxes(
        &self,
        scene: &Scene,
        workspace: &Workspace,
        canvas_id: Id,
        (lx, ly, s): (f32, f32, f32),
    ) -> Vec<AnyElement> {
        let mut boxes: Vec<[(f32, f32); 4]> = Vec::new();
        let mut labels = Vec::new();
        for object in scene.objects.iter().filter(|o| !o.is_empty()) {
            let Some(source) = object.source else { continue };
            if blocked(source).is_none() {
                continue;
            }
            let Some(frame) = self.frame_of(scene, object, canvas_id).filter(|f| f.visible) else { continue };
            let outline = geo::outline(&frame).map(|(x, y)| (lx + x * s, ly + y * s));
            let name = workspace
                .sources
                .get(&source)
                .and_then(|src| {
                    let path = src.settings["local_file"].as_str().or(src.settings["file"].as_str())?;
                    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| object.name.clone());
            let (w, h) = (frame.width * s, frame.height * s);
            labels.push((outline[0], w, h, name));
            boxes.push(outline);
        }
        if boxes.is_empty() {
            return Vec::new();
        }
        let colour = tok::error();
        let mut out = vec![
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let o = bounds.origin;
                    let mut dashes = Vec::new();
                    for b in &boxes {
                        for k in 0..4 {
                            dashed(&mut dashes, b[k], b[(k + 1) % 4]);
                        }
                    }
                    let mut path = PathBuilder::stroke(px(1.5));
                    for (a, b) in dashes {
                        path.move_to(point(o.x + px(a.0), o.y + px(a.1)));
                        path.line_to(point(o.x + px(b.0), o.y + px(b.1)));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, colour);
                    }
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        ];
        out.extend(labels.into_iter().map(|((x, y), w, h, name)| {
            div()
                .absolute()
                .left(px(x + 6.))
                .top(px(y + 6.))
                .max_w(px((w - 12.).max(0.)))
                .when(h < 28. || w < 40., |d| d.hidden())
                .truncate()
                .text_size(px(11.))
                .text_color(tok::error())
                .child(format!("Can't read {name}"))
                .into_any_element()
        }));
        out
    }

    /// The Inspector's line under a media file (a source or a playlist's file), if the host says
    /// it can't be read, or only partly.
    pub(super) fn cant_read_line(&self, why: Option<CantRead>) -> Option<AnyElement> {
        let why = why?;
        let blocked = !why.plays();
        Some(reason_line("cant-read-tip", &describe_source(&why), blocked).into_any_element())
    }
}
