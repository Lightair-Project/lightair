//! Project backups and versions (docs/plans/editor-media.md, E2-09): File › Versions… lists the
//! project now, the versions the person named and the automatic backups, and restores one (the
//! current state is first kept as "Before restoring", and the restore is one undo step). While
//! editing, a backup is taken every few minutes (never while idle) on a thread; copies live in
//! the workspace beside the project, so copying the project copies its versions.

use std::time::{Duration, Instant};

use chrono::TimeZone;
use lightair_render::media_facts::BackupSettings;
use lightair_render::versions::{self, Kind, Version};
use serde_json::Value;

use super::sheets::sheet_row;
use super::*;

#[derive(Default)]
pub(super) struct Versions {
    /// The sheet is open: the typed name, the picked row's file, the list as read.
    pub open: bool,
    name: String,
    picked: Option<String>,
    list: Vec<Version>,
    /// When the last automatic backup was taken (or the project opened).
    last_backup: Option<Instant>,
    /// When the project was last saved, for the "Now" row.
    saved_at: Option<chrono::DateTime<chrono::Local>>,
}

fn clock(ms: i64) -> String {
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let now = chrono::Local::now();
    if t.date_naive() == now.date_naive() { format!("Today {}", t.format("%H:%M")) } else { t.format("%d %b %H:%M").to_string() }
}

impl EditSession {
    /// File › Versions…
    pub(super) fn open_versions(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none() || self.workspace.is_none() {
            return;
        }
        self.versions.open = true;
        self.versions.picked = None;
        self.versions.name.clear();
        self.read_versions();
        cx.notify();
    }

    fn close_versions(&mut self, cx: &mut Context<Self>) {
        self.versions.open = false;
        cx.notify();
    }

    fn read_versions(&mut self) {
        if let (Some(ws), Some(p)) = (&self.workspace, &self.project) {
            self.versions.list = versions::list(ws, p.id);
        }
    }

    /// After a change: an automatic backup when it's time (a thread; nothing when idle).
    pub(super) fn maybe_backup(&mut self) {
        let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.clone()) else { return };
        let s = p.backup_settings();
        let now = Instant::now();
        let last = *self.versions.last_backup.get_or_insert(now);
        if s.every_min == 0 || now.duration_since(last) < Duration::from_secs(s.every_min as u64 * 60) {
            return;
        }
        self.backup_now(ws, p, s);
    }

    fn backup_now(&mut self, ws: PathBuf, p: Project, s: BackupSettings) {
        self.versions.last_backup = Some(Instant::now());
        std::thread::spawn(move || {
            let _ = versions::save(&ws, &p, Kind::Auto, "Auto backup");
            versions::trim(&ws, p.id, s.keep as usize);
        });
    }

    /// Save version: a named copy of the project now.
    fn save_version(&mut self, cx: &mut Context<Self>) {
        let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.clone()) else { return };
        let name = self.versions.name.trim().to_string();
        let name = if name.is_empty() { format!("Version {}", self.versions.list.iter().filter(|v| v.kind == Kind::Named).count() + 1) } else { name };
        match versions::save(&ws, &p, Kind::Named, &name) {
            Ok(_) => {
                self.versions.name.clear();
                self.comp.inputs.remove("version-name");
            }
            Err(e) => self.note = Some(format!("The version couldn't be saved: {e}").into()),
        }
        self.read_versions();
        cx.notify();
    }

    /// Restore: the current state kept as "Before restoring", then the version in its place, as
    /// one undo step.
    fn restore_version(&mut self, cx: &mut Context<Self>) {
        let (Some(ws), Some(p), Some(file)) = (self.workspace.clone(), self.project.clone(), self.versions.picked.clone()) else { return };
        let Ok(old) = versions::load(&ws, p.id, &file) else {
            self.note = Some("That version couldn't be read.".into());
            cx.notify();
            return;
        };
        let _ = versions::save(&ws, &p, Kind::BeforeRestore, "Before restoring");
        self.change_project(
            move |p| {
                let (id, modified, created) = (p.id, p.modified_ms, p.created_ms);
                *p = old;
                p.id = id;
                p.created_ms = created;
                p.modified_ms = modified;
            },
            cx,
        );
        // the canvas shown may be gone; the player starts again on the restored edit
        if let Some(p) = &self.project
            && p.canvas(self.canvas).is_none()
        {
            self.canvas = p.canvases[0].id;
        }
        self.restart_renderer(cx);
        self.versions.picked = None;
        self.read_versions();
        cx.notify();
    }

    fn set_backups(&mut self, f: impl FnOnce(&mut BackupSettings), cx: &mut Context<Self>) {
        let Some(p) = self.project.as_mut() else { return };
        let mut s = p.backup_settings();
        f(&mut s);
        p.set_backup_settings(s);
        self.model.commit();
        cx.notify();
    }

    /// The typed-name field of the sheet.
    pub(super) fn sync_versions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.versions.open {
            return;
        }
        let set: super::comp_ui::SetValue = std::rc::Rc::new(|this: &mut EditSession, v: Value, cx: &mut Context<EditSession>| {
            this.versions.name = v.as_str().unwrap_or_default().to_string();
            cx.notify();
        });
        let name = self.versions.name.clone();
        self.want_text("version-name", &name, "Name this version", set, window, cx);
    }

    /// The sheet, when open.
    pub(super) fn versions_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.versions.open {
            return None;
        }
        let p = self.project.as_ref()?;
        let s = p.backup_settings();
        let picked = self.versions.picked.clone();
        let row = |id: SharedString, icon: &'static str, name: String, time: String, file: Option<String>, cx: &mut Context<Self>| {
            let on = file.is_some() && file == picked;
            let f = file.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .text_size(px(12.))
                .when(file.is_some(), |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                .when(on, |d| d.bg(tok::bg_selected()))
                .child(ui::icon(icon).size(px(13.)).text_color(tok::text_tertiary()))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(div().flex_none().text_color(tok::text_tertiary()).child(time))
                .children((on).then(|| Button::new("ed-ver-restore").label("Restore").xsmall().primary().on_click(cx.listener(|this, _, _, cx| this.restore_version(cx)))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if f.is_some() {
                        this.versions.picked = f.clone();
                        cx.notify();
                    }
                }))
        };
        let now_time = match self.versions.saved_at {
            Some(t) => format!("Saved {}", t.format("%H:%M")),
            None => "Saved".to_string(),
        };
        let heading = |t: &'static str| div().pt_2().pb_1().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(t);
        let mut list = div().id("ed-ver-list").flex().flex_col().max_h(px(260.)).scroll_y("ed-ver-list").child(row("ed-ver-now".into(), "circle-dot", "Now".into(), now_time, None, cx));
        let named: Vec<&Version> = self.versions.list.iter().filter(|v| v.kind == Kind::Named).collect();
        let autos: Vec<&Version> = self.versions.list.iter().filter(|v| v.kind != Kind::Named).collect();
        if !named.is_empty() {
            list = list.child(heading("SAVED BY YOU"));
            for (i, v) in named.iter().enumerate() {
                list = list.child(row(SharedString::from(format!("ed-ver-n{i}")), "flag", v.name.clone(), clock(v.time_ms), Some(v.file.clone()), cx));
            }
        }
        if !autos.is_empty() {
            list = list.child(heading("BACKED UP AUTOMATICALLY"));
            for (i, v) in autos.iter().enumerate() {
                let name = if v.kind == Kind::BeforeRestore { "Before restoring" } else { "Auto backup" };
                list = list.child(row(SharedString::from(format!("ed-ver-a{i}")), "clock", name.into(), clock(v.time_ms), Some(v.file.clone()), cx));
            }
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().children(self.comp.inputs.get("version-name").map(|i| TextInput::new(i).small())))
                    .child(Button::new("ed-ver-save").label("Save version").small().primary().on_click(cx.listener(|this, _, _, cx| this.save_version(cx)))),
            )
            .child(list)
            .child(div().h(px(1.)).my_1().bg(tok::border()))
            .child(sheet_row("Back up every", Some("Backups are taken while you edit, never while idle, and are stored inside the project, so copying the project copies its versions."), self.segmented(SharedString::from("ed-ver-every"), &[("5", 5u32), ("15", 15), ("30", 30), ("60", 60), ("Off", 0)], s.every_min, |this, v, cx| this.set_backups(|s| s.every_min = v, cx), cx).flex_1()))
            .child(sheet_row("Keep", Some("The newest automatic backups kept; the rest are removed. Versions you name are never removed."), self.segmented(SharedString::from("ed-ver-keep"), &[("10", 10u32), ("20", 20), ("50", 50)], s.keep, |this, v, cx| this.set_backups(|s| s.keep = v, cx), cx).flex_1()));
        let footer = Button::new("ed-ver-close").label("Done").small().outline().on_click(cx.listener(|this, _, _, cx| this.close_versions(cx)));
        Some(self.sheet("ed-versions-sheet", "Versions", 480.0, body, footer, |this, cx| this.close_versions(cx), cx))
    }

    /// For the check driver: `open`, `save <name>`, `backup` (one now), `pick <n>` (the nth listed), `restore`, `close`.
    pub fn check_versions(&mut self, what: &str, cx: &mut Context<Self>) {
        let mut it = what.splitn(2, ' ');
        match (it.next(), it.next()) {
            (Some("open"), _) => self.open_versions(cx),
            (Some("close"), _) => self.close_versions(cx),
            (Some("save"), n) => {
                self.versions.name = n.unwrap_or("").trim().to_string();
                self.save_version(cx);
            }
            (Some("backup"), _) => {
                if let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.clone()) {
                    let s = p.backup_settings();
                    let _ = versions::save(&ws, &p, Kind::Auto, "Auto backup");
                    versions::trim(&ws, p.id, s.keep as usize);
                    self.read_versions();
                }
                cx.notify();
            }
            (Some("pick"), Some(n)) => {
                let named: Vec<&Version> = self.versions.list.iter().filter(|v| v.kind == Kind::Named).collect();
                let autos: Vec<&Version> = self.versions.list.iter().filter(|v| v.kind != Kind::Named).collect();
                let i: usize = n.trim().parse().unwrap_or(0);
                self.versions.picked = named.iter().chain(autos.iter()).nth(i).map(|v| v.file.clone());
                cx.notify();
            }
            (Some("restore"), _) => self.restore_version(cx),
            _ => {}
        }
    }
}

impl EditSession {
    pub(super) fn versions_json(&self) -> serde_json::Value {
        let (Some(ws), Some(p)) = (&self.workspace, &self.project) else { return serde_json::json!({}) };
        serde_json::json!({"versions": versions::list(ws, p.id).into_iter().map(|v| serde_json::json!({
            "version": v.file,
            "name": v.name,
            "kind": match v.kind { Kind::Named => "named", Kind::Auto => "auto", Kind::BeforeRestore => "before_restore" },
            "time_ms": v.time_ms,
        })).collect::<Vec<_>>(), "backups": p.backup_settings().every_min, "keep": p.backup_settings().keep})
    }

    pub(super) fn version_api_save(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.versions.name = name.to_string();
        let before = self.versions.list.len();
        self.read_versions();
        let _ = before;
        self.save_version(cx);
        Ok(())
    }

    pub(super) fn version_api_restore(&mut self, file: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.read_versions();
        if !self.versions.list.iter().any(|v| v.file == file) {
            return Err(format!("no version {file}"));
        }
        self.versions.picked = Some(file.to_string());
        self.restore_version(cx);
        Ok(())
    }
}
