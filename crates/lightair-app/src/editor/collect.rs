//! Collect files (docs/plans/editor-media.md, E2-07): File › Collect Files… copies the project's
//! media into one folder, on a thread of its own (file by file, each flushed to disk), then points
//! the project at the copies in one undo step so it opens anywhere. The originals are never
//! moved or deleted. Files with the same name from different folders go in numbered subfolders.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Disableable;

use super::sheets::{bytes, sheet_row};
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Include {
    Used,
    All,
}

/// How a copy is going.
#[derive(Clone, Default)]
pub(super) struct Progress {
    pub file: usize,
    pub files: usize,
    pub name: String,
    pub done: u64,
    pub total: u64,
}

pub(super) struct Collect {
    include: Include,
    dest: PathBuf,
    relink: bool,
    progress: Option<Progress>,
    stop: Arc<AtomicBool>,
    skipped: Vec<String>,
    /// Finished: files copied (Show in Finder).
    done: Option<usize>,
    failed: Option<String>,
}

/// What a copy sent back.
pub(super) struct Collected {
    /// (original, copy) for every file copied.
    pub copied: Vec<(PathBuf, PathBuf)>,
    pub skipped: Vec<String>,
    pub stopped: bool,
    pub error: Option<String>,
}

impl EditSession {
    /// File › Collect Files…
    pub(super) fn open_collect(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        if self.project.is_none() {
            return;
        }
        let dest = ws.parent().unwrap_or(&ws).join("Collected");
        self.collect = Some(Collect { include: Include::Used, dest, relink: true, progress: None, stop: Arc::new(AtomicBool::new(false)), skipped: Vec::new(), done: None, failed: None });
        cx.notify();
    }

    fn close_collect(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = &self.collect {
            c.stop.store(true, Ordering::Relaxed);
        }
        self.collect = None;
        cx.notify();
    }

    /// The files to copy: each distinct file once, with its size (offline ones apart).
    fn collect_files(&self, include: Include) -> (Vec<(PathBuf, u64)>, Vec<String>) {
        let Some(p) = &self.project else { return (Vec::new(), Vec::new()) };
        let (mut files, mut offline): (Vec<(PathBuf, u64)>, Vec<String>) = (Vec::new(), Vec::new());
        let mut seen = std::collections::HashSet::new();
        for m in p.media.iter().filter(|m| matches!(m.kind, MediaKind::Video | MediaKind::Audio | MediaKind::Image)) {
            if include == Include::Used && !p.media_used(m.id) {
                continue;
            }
            for path in std::iter::once(&m.path).chain(m.audio.iter()) {
                if !seen.insert(path.clone()) {
                    continue;
                }
                match std::fs::metadata(path) {
                    Ok(meta) if meta.is_file() => files.push((path.clone(), meta.len())),
                    _ => offline.push(path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                }
            }
        }
        (files, offline)
    }

    fn start_collect(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.collect.as_ref() else { return };
        let (files, offline) = self.collect_files(c.include);
        let dest = c.dest.clone();
        let stop = c.stop.clone();
        stop.store(false, Ordering::Relaxed);
        let total: u64 = files.iter().map(|f| f.1).sum();
        let n = files.len();
        if let Some(c) = self.collect.as_mut() {
            c.progress = Some(Progress { files: n, total, ..Default::default() });
            c.skipped = offline.iter().map(|n| format!("{n} is offline and was skipped.")).collect();
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = copy_all(&files, &dest, &stop, |p| {
                let _ = tx.send(Done::CollectProgress(p));
            });
            let _ = tx.send(Done::Collected(Box::new(Collected { copied: result.0, skipped: Vec::new(), stopped: result.1, error: result.2 })));
        });
        cx.notify();
    }

    pub(super) fn take_collect_progress(&mut self, p: Progress, cx: &mut Context<Self>) {
        if let Some(c) = self.collect.as_mut() {
            c.progress = Some(p);
            cx.notify();
        }
    }

    pub(super) fn take_collected(&mut self, r: Collected, cx: &mut Context<Self>) {
        let Some(c) = self.collect.as_mut() else { return };
        c.progress = None;
        let _ = r.skipped;
        if let Some(e) = r.error {
            c.failed = Some(e);
        } else if r.stopped {
            // stopped: what's copied stays, nothing is relinked
            self.collect = None;
        } else {
            let n = r.copied.len();
            let relink = c.relink;
            c.done = Some(n);
            if relink {
                let map: HashMap<PathBuf, PathBuf> = r.copied.into_iter().collect();
                self.change_project(
                    move |p| {
                        for m in p.media.iter_mut() {
                            if let Some(new) = map.get(&m.path) {
                                m.path = new.clone();
                            }
                            for a in m.audio.iter_mut() {
                                if let Some(new) = map.get(a) {
                                    *a = new.clone();
                                }
                            }
                        }
                    },
                    cx,
                );
                self.proxies_made.set(None);
                self.restart_renderer(cx);
            }
        }
        cx.notify();
    }

    /// The sheet, when open.
    pub(super) fn collect_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.collect.as_ref()?;
        let (files, offline) = self.collect_files(c.include);
        let need: u64 = files.iter().map(|f| f.1).sum();
        let free = lightair_platform::files::free_bytes(&c.dest);
        let fits = free.is_none_or(|f| f >= need);
        let tight = free.is_some_and(|f| fits && (f as f64) < need as f64 * 1.2);
        let home = std::env::home_dir().unwrap_or_default();
        let shown = c.dest.strip_prefix(&home).map_or(c.dest.display().to_string(), |p| format!("~/{}", p.display()));
        let running = c.progress.is_some();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(sheet_row("Include", None, self.segmented(SharedString::from("ed-col-inc"), &[("Used on the timeline", Include::Used), ("All media", Include::All)], c.include, |this, v, cx| {
                if let Some(c) = &mut this.collect {
                    c.include = v;
                }
                cx.notify();
            }, cx).flex_1()))
            .child(sheet_row(
                "Copy to",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(div().flex_1().min_w_0().truncate().font_family(ui::MONO).text_size(px(11.)).child(shown))
                    .child(Button::new("ed-col-choose").label("Choose…").xsmall().outline().on_click(cx.listener(|this, _, window, cx| this.choose_collect_folder(window, cx)))),
            ))
            .child(sheet_row("Relink project", Some("Points the project at the copies, so it opens anywhere. Turn off to keep the original files as they are."), self.segmented(SharedString::from("ed-col-relink"), &[("On", true), ("Off", false)], c.relink, |this, v, cx| {
                if let Some(c) = &mut this.collect {
                    c.relink = v;
                }
                cx.notify();
            }, cx).w(px(120.))))
            .child(
                div()
                    .pt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.))
                    .child(div().text_color(tok::text_secondary()).child(format!("{} file{} · {}", files.len(), if files.len() == 1 { "" } else { "s" }, bytes(need))))
                    .children(free.map(|f| div().text_color(if !fits { tok::error() } else if tight { tok::warn() } else { tok::text_tertiary() }).child(format!("{} free", bytes(f))))),
            );
        for n in offline.iter() {
            body = body.child(div().text_size(px(11.)).text_color(tok::warn()).child(format!("{n} is offline and will be skipped.")));
        }
        if let Some(p) = &c.progress {
            let fr = if p.total == 0 { 0.0 } else { p.done as f32 / p.total as f32 };
            let id = ElementId::from("ed-collect-bar");
            let now = std::time::Instant::now();
            let e = ui::motion::remembered(&id, fr, now);
            body = body
                .child(div().id(id).mt_2().h(px(4.)).rounded_full().bg(tok::bg_app()).child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(e.value(now).clamp(0.0, 1.0)))))
                .child(ui::motion::ticking(e.moving(now)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(11.))
                        .text_color(tok::text_secondary())
                        .child(div().min_w_0().truncate().child(format!("Copying {} of {} · {}", p.file.max(1), p.files, p.name)))
                        .child(div().flex_none().child(format!("{:.0}% · {} of {}", fr * 100.0, bytes(p.done), bytes(p.total)))),
                );
        }
        for w in &c.skipped {
            body = body.child(div().text_size(px(11.)).text_color(tok::warn()).child(w.clone()));
        }
        if let Some(e) = &c.failed {
            body = body.child(div().text_size(px(11.)).text_color(tok::error()).child(e.clone()));
        }
        if let Some(n) = c.done {
            body = body.child(div().pt_1().text_size(px(12.)).text_color(tok::text()).child(format!("Done. {n} file{}", if n == 1 { "" } else { "s" })));
        }
        let dest = c.dest.clone();
        let footer = if c.done.is_some() {
            div()
                .flex()
                .gap_2()
                .child(Button::new("ed-col-show").label(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }).small().outline().on_click(move |_, _, _| {
                    let _ = lightair_platform::files::reveal(&dest);
                }))
                .child(Button::new("ed-col-ok").label("Done").small().primary().on_click(cx.listener(|this, _, _, cx| this.close_collect(cx))))
        } else {
            div()
                .flex()
                .gap_2()
                .child(Button::new("ed-col-cancel").label("Cancel").small().ghost().on_click(cx.listener(|this, _, _, cx| {
                    if this.collect.as_ref().is_some_and(|c| c.progress.is_some()) {
                        // stops the copy: what's copied stays, nothing is relinked
                        if let Some(c) = &this.collect {
                            c.stop.store(true, Ordering::Relaxed);
                        }
                    } else {
                        this.close_collect(cx);
                    }
                })))
                .child(Button::new("ed-col-go").label("Collect").small().primary().disabled(running || !fits || files.is_empty()).on_click(cx.listener(|this, _, _, cx| this.start_collect(cx))))
        };
        Some(self.sheet("ed-collect-sheet", "Collect files", 500.0, body, footer, |this, cx| this.close_collect(cx), cx))
    }

    fn choose_collect_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                if let Some(c) = &mut this.collect {
                    c.dest = folder;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// For the check driver: `open`, `all`, `dest <folder>`, `relink <on|off>`, `go`, `close`.
    pub fn check_collect(&mut self, what: &str, cx: &mut Context<Self>) {
        let mut it = what.splitn(2, ' ');
        match (it.next(), it.next()) {
            (Some("open"), _) => self.open_collect(cx),
            (Some("go"), _) => self.start_collect(cx),
            (Some("close"), _) => self.close_collect(cx),
            (Some("all"), _) => {
                if let Some(c) = &mut self.collect {
                    c.include = Include::All;
                }
                cx.notify();
            }
            (Some("dest"), Some(d)) => {
                if let Some(c) = &mut self.collect {
                    c.dest = PathBuf::from(d.trim());
                }
                cx.notify();
            }
            (Some("relink"), Some(v)) => {
                if let Some(c) = &mut self.collect {
                    c.relink = v.trim() != "off";
                }
                cx.notify();
            }
            _ => {}
        }
    }
}

/// Copies each file into `dest` (a file of the same name from another folder goes in a numbered
/// subfolder), flushing each to disk. Returns what was copied, whether it was stopped, and an
/// error that ended it.
fn copy_all(files: &[(PathBuf, u64)], dest: &Path, stop: &AtomicBool, progress: impl Fn(Progress)) -> (Vec<(PathBuf, PathBuf)>, bool, Option<String>) {
    let total: u64 = files.iter().map(|f| f.1).sum();
    let mut copied: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut taken: HashMap<PathBuf, ()> = HashMap::new();
    let mut done = 0u64;
    if let Err(e) = std::fs::create_dir_all(dest) {
        return (copied, false, Some(format!("{}: {e}", dest.display())));
    }
    for (i, (src, _)) in files.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return (copied, true, None);
        }
        let name = src.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        // the first free place: the folder, then numbered subfolders
        let mut target = dest.join(&name);
        let mut n = 1;
        while taken.contains_key(&target) || (target.exists() && !same_file(src, &target)) {
            n += 1;
            target = dest.join(n.to_string()).join(&name);
        }
        taken.insert(target.clone(), ());
        let label = name.to_string_lossy().into_owned();
        let result = (|| -> std::io::Result<bool> {
            if let Some(d) = target.parent() {
                std::fs::create_dir_all(d)?;
            }
            // already there, the same file (collected before): not copied again
            if target.exists() {
                done += std::fs::metadata(&target).map_or(0, |m| m.len());
                return Ok(true);
            }
            let part = target.with_extension("part");
            let mut from = std::fs::File::open(src)?;
            let mut to = std::fs::File::create(&part)?;
            let mut buf = vec![0u8; 4 << 20];
            loop {
                if stop.load(Ordering::Relaxed) {
                    drop(to);
                    let _ = std::fs::remove_file(&part);
                    return Ok(false);
                }
                let k = from.read(&mut buf)?;
                if k == 0 {
                    break;
                }
                to.write_all(&buf[..k])?;
                done += k as u64;
                progress(Progress { file: i + 1, files: files.len(), name: label.clone(), done, total });
            }
            to.sync_all()?;
            std::fs::rename(&part, &target)?;
            Ok(true)
        })();
        match result {
            Ok(true) => copied.push((src.clone(), target)),
            Ok(false) => return (copied, true, None),
            Err(e) => return (copied, false, Some(format!("{label}: {e}"))),
        }
    }
    (copied, false, None)
}

/// Whether two paths are the same size and content (a file collected before).
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.len() == y.len() && lightair_render::sequence::content_name(a) == lightair_render::sequence::content_name(b),
        _ => false,
    }
}

impl EditSession {
    /// Collect files without the sheet (the Remote API): the copy runs in the background.
    pub(super) fn collect_api(&mut self, dest: Option<PathBuf>, all: bool, relink: bool, cx: &mut Context<Self>) -> Result<(), String> {
        if self.collect.as_ref().is_some_and(|c| c.progress.is_some()) {
            return Err("a copy is already running".into());
        }
        self.open_collect(cx);
        let Some(c) = self.collect.as_mut() else { return Err("no project is open".into()) };
        if let Some(d) = dest {
            c.dest = d;
        }
        c.include = if all { Include::All } else { Include::Used };
        c.relink = relink;
        self.start_collect(cx);
        Ok(())
    }

    pub(super) fn collect_status(&self) -> serde_json::Value {
        match &self.collect {
            None => serde_json::json!({"state": "idle"}),
            Some(c) => match (&c.progress, c.done, &c.failed) {
                (_, _, Some(e)) => serde_json::json!({"state": "failed", "error": e}),
                (Some(p), _, _) => serde_json::json!({"state": "copying", "file": p.file, "files": p.files, "bytes": p.done, "total": p.total}),
                (_, Some(n), _) => serde_json::json!({"state": "done", "files": n, "dest": c.dest, "skipped": c.skipped}),
                _ => serde_json::json!({"state": "open"}),
            },
        }
    }
}
