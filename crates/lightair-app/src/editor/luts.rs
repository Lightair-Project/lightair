//! LUTs in the inspector's Adjust tab (docs/plans/editor-luts.md, E1-05): a `.cube` table for a
//! clip, an image or an adjustment layer, picked from the recent ones, the LUT folder or a file
//! dialog, and how strongly it shows. A LUT is the clip's `fx.lut` effect, so it runs with the
//! effects, before the grade.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::looks::{label_hint, line};
use super::*;
use lightair_render::sequence::{Clip, ClipEffect};

/// How many recent LUTs are kept.
const RECENT: usize = 5;

/// The LUT controls' state.
#[derive(Default)]
pub(super) struct LutUi {
    /// The picker is showing.
    open: bool,
    /// The `.cube` and `.png` looks of the LUT folder (read when the picker opens).
    folder: Vec<PathBuf>,
    /// What each file turned out to be: its table's size, or why it can't be used.
    info: RefCell<HashMap<PathBuf, Result<usize, String>>>,
}

/// A file's table size, read from its header (the first lines), or why it can't be used.
fn read_info(path: &Path) -> Result<usize, String> {
    use std::io::Read;
    if !is_cube(path) {
        return Err("Not a .cube or .png look".into());
    }
    // a .png look (a Hald image or a strip of tiles): read whole, it's small
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return lightair_render::fx::png_lut(&std::fs::read(path).map_err(|_| "The file can't be read (moved or deleted?). Pick it again.".to_string())?)
            .map(|c| c.size)
            .map_err(|e| format!("Not a look: {e}"));
    }
    let mut head = vec![0u8; 8192];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|_| "The file can't be read (moved or deleted?). Pick it again.".to_string())?;
    let head = String::from_utf8_lossy(&head[..n]);
    for l in head.lines() {
        let l = l.trim();
        // a 1D curve: drawn as a 3D table of the largest size
        if l.starts_with("LUT_1D_SIZE") {
            return Ok(lightair_render::fx::LUT_MAX);
        }
        if let Some(s) = l.strip_prefix("LUT_3D_SIZE") {
            return s.trim().parse().map_err(|_| "An unreadable size".to_string());
        }
    }
    Err("No LUT_3D_SIZE in the file".into())
}

/// The `.cube` and `.png` looks in `dir` and one level of folders below it.
fn scan(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                out.extend(rd.flatten().map(|e| e.path()).filter(|p| is_cube(p)));
            }
        } else if is_cube(&p) {
            out.push(p);
        }
    }
    out.sort_by_key(|p| p.file_name().map(|n| n.to_ascii_lowercase()));
    out
}

/// A look's file: a `.cube` (3D or 1D) or a `.png` (a Hald image or a strip of tiles).
fn is_cube(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("cube") || e.eq_ignore_ascii_case("png"))
}

fn name_of(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn folder_of(p: &Path) -> String {
    p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn small(t: &'static str) -> Div {
    div().px_2().pt_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(t)
}

/// The clip's LUT effect, if it has one.
fn lut_of(c: &Clip) -> Option<&ClipEffect> {
    c.effects.iter().find(|e| e.kind == "fx.lut")
}

impl EditSession {
    fn lut_info(&self, p: &Path) -> Result<usize, String> {
        self.lut_ui.info.borrow_mut().entry(p.to_path_buf()).or_insert_with(|| read_info(p)).clone()
    }

    /// Puts `file` on the clip as its LUT (a new one at full strength, or the one it has), or
    /// takes it off (`None`).
    fn set_lut(&mut self, clip: Id, file: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(f) = &file {
            // a bad file is shown, not put on
            if self.lut_info(f).is_err() {
                cx.notify();
                return;
            }
            let mut p = crate::prefs::load_from(&crate::prefs::path());
            p.editor.recent_luts.retain(|r| r != f);
            p.editor.recent_luts.insert(0, f.clone());
            p.editor.recent_luts.truncate(RECENT);
            let _ = crate::prefs::save_to(&crate::prefs::path(), &p);
        }
        self.change(
            |s| {
                let Some(c) = s.clip_mut(clip) else { return };
                match file {
                    Some(f) => {
                        let path = serde_json::json!(f.to_string_lossy());
                        if let Some(e) = c.effects.iter_mut().find(|e| e.kind == "fx.lut") {
                            e.settings.insert("file".into(), path);
                        } else {
                            let mut m = serde_json::Map::new();
                            m.insert("file".into(), path);
                            m.insert("amount".into(), serde_json::json!(1.0));
                            c.effects.push(ClipEffect::new("fx.lut", m));
                        }
                    }
                    None => {
                        if let Some(n) = c.effects.iter().position(|e| e.kind == "fx.lut") {
                            let gone = c.effects.remove(n);
                            let prefix = format!("fx.{}.", gone.id);
                            c.anim.retain(|p, _| !p.starts_with(&prefix));
                        }
                    }
                }
            },
            cx,
        );
    }

    fn open_lut_picker(&mut self, cx: &mut Context<Self>) {
        let folder = crate::prefs::load_from(&crate::prefs::path()).editor.lut_folder;
        self.lut_ui.folder = folder.map(|d| scan(&d)).unwrap_or_default();
        self.lut_ui.open = true;
        cx.notify();
    }

    fn browse_lut(&mut self, clip: Id, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                this.set_lut(clip, Some(path), cx);
                this.lut_ui.open = false;
            });
        })
        .detach();
    }

    fn set_lut_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Set LUT folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let mut p = crate::prefs::load_from(&crate::prefs::path());
                p.editor.lut_folder = Some(dir.clone());
                let _ = crate::prefs::save_to(&crate::prefs::path(), &p);
                this.lut_ui.folder = scan(&dir);
                cx.notify();
            });
        })
        .detach();
    }

    /// One row of the picker: the LUT's name and folder, a ✓ when it's the clip's, a ⚠ (reason in
    /// its tooltip) when it can't be used.
    fn lut_row(
        &self,
        id: (&'static str, usize),
        clip: Id,
        path: &Path,
        chosen: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bad = self.lut_info(path).err();
        let target = path.to_path_buf();
        let mut row = div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(tok::bg_selected()))
            .when(chosen, |d| d.bg(tok::bg_selected()))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(name_of(path)))
            .child(
                div()
                    .max_w(px(80.))
                    .truncate()
                    .text_size(px(10.5))
                    .text_color(tok::text_tertiary())
                    .child(folder_of(path)),
            );
        if chosen {
            row = row.child(ui::icon("check").size(px(12.)).text_color(tok::accent_primary()));
        }
        if let Some(why) = bad {
            row = row
                .child(ui::icon("triangle-alert").size(px(12.)).text_color(tok::text_tertiary()))
                .tooltip(ui::tip(why));
        }
        row.on_click(cx.listener(move |this, _, _, cx| {
            this.set_lut(clip, Some(target.clone()), cx);
            if this.lut_info(&target).is_ok() {
                this.lut_ui.open = false;
            }
        }))
    }

    /// The LUT section: the card (or Choose LUT), the picker, the strength.
    pub(super) fn lut_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let mut body = body.child(label_hint(
            "COLOUR LOOK-UP TABLE",
            "A .cube or .png look that maps colours, such as a camera maker's log-to-Rec.709 look. It runs before the grade, so the wheels act on the result.",
        ));
        let current = lut_of(c).and_then(|e| e.settings.get("file")).and_then(|f| f.as_str()).map(PathBuf::from);
        match &current {
            Some(path) => {
                let info = self.lut_info(path);
                let sub = match &info {
                    Ok(n) => format!("{n}³ · .{}", path.extension().map_or("cube".into(), |e| e.to_string_lossy().to_lowercase())),
                    Err(why) => format!("⚠ {why}"),
                };
                body = body.child(
                    div()
                        .id("ed-lut-card")
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(tok::border())
                        .cursor_pointer()
                        .hover(|d| d.bg(tok::bg_selected()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name_of(path)),
                                )
                                .child(line(sub)),
                        )
                        .child(ui::icon_button("ed-lut-off", "x", tok::text_secondary()).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_lut(cid, None, cx);
                            },
                        )))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.lut_ui.open {
                                this.lut_ui.open = false;
                                cx.notify();
                            } else {
                                this.open_lut_picker(cx);
                            }
                        })),
                );
            }
            None => {
                body = body.child(
                    div()
                        .id("ed-lut-choose")
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .h(px(34.))
                        .rounded(px(8.))
                        .border_1()
                        .border_dashed()
                        .border_color(tok::text_tertiary())
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.bg(tok::bg_selected()))
                        .child(ui::icon("plus").size(px(12.)))
                        .child("Choose LUT")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.lut_ui.open {
                                this.lut_ui.open = false;
                                cx.notify();
                            } else {
                                this.open_lut_picker(cx);
                            }
                        })),
                );
            }
        }
        if self.lut_ui.open {
            let prefs = crate::prefs::load_from(&crate::prefs::path()).editor;
            let mut list =
                div().flex().flex_col().gap_0p5().p_1().rounded(px(8.)).border_1().border_color(tok::border());
            let is = |p: &PathBuf| current.as_ref() == Some(p);
            if !prefs.recent_luts.is_empty() {
                list = list.child(small("Recent"));
                for (i, p) in prefs.recent_luts.iter().enumerate() {
                    list = list.child(self.lut_row(("ed-lut-recent", i), cid, p, is(p), cx));
                }
            }
            if let Some(dir) = &prefs.lut_folder {
                let _ = dir;
                list = list.child(small("In your LUT folder"));
                if self.lut_ui.folder.is_empty() {
                    list = list.child(line("No .cube or .png looks here"));
                }
                for (i, p) in self.lut_ui.folder.iter().enumerate() {
                    list = list.child(self.lut_row(("ed-lut-folder", i), cid, p, is(p), cx));
                }
            }
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pt_1()
                    .child(
                        Button::new("ed-lut-browse")
                            .label("Browse…")
                            .icon(ui::icon("folder-open"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, window, cx| this.browse_lut(cid, window, cx))),
                    )
                    .child(
                        Button::new("ed-lut-folder-set")
                            .label("Set LUT folder")
                            .xsmall()
                            .ghost()
                            .tooltip("The folder Lightair lists .cube and .png looks from.")
                            .on_click(cx.listener(|this, _, window, cx| this.set_lut_folder(window, cx))),
                    ),
            );
            body = body.child(list);
        }
        if let Some(e) = lut_of(c) {
            body = body.child(self.keyed(
                c,
                format!("fx.{}.amount", e.id),
                "Strength",
                std::rc::Rc::new(|v| format!("{:.0}%", v * 100.0)),
                0.05,
                (0.0, 1.0),
                cx,
            ));
        }
        body
    }
}
