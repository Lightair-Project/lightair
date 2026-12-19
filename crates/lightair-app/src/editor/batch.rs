//! Export's Batch tab (docs/plans/editor-compositions-design.md, screen 3): a JSON or CSV file,
//! its columns matched to the project's variables (by label or name, ignoring case, spaces and
//! `_`), a file name pattern with `{{ }}`, a row previewed; then one export per row: the project
//! filled with the row's values (`Project::resolved`), its canvas exported as One video would.
//! Rows that fail say why and the rest go on. The Remote API's `editor.export.start` takes
//! `batch: { rows | file, name }` and runs the same.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use lightair_render::exporter::ExportSettings;
use lightair_render::sequence::{Project, Variable, VariableKind};
use serde_json::{Map, Value};

use super::comp_ui::{kind_icon, label_of, section_title};
use gpui_kit::component::Disableable;

use super::*;

/// A batch running: how many are done, the file being made, since when, its stop.
pub(super) struct Running {
    total: usize,
    done: usize,
    file: String,
    progress: f32,
    started: Instant,
    stop: Arc<AtomicBool>,
}

/// One row's result: its number (from 1), what it's called (its first text value), its file or
/// why not.
#[derive(Clone)]
pub(super) struct RowResult {
    pub row: usize,
    pub name: String,
    pub result: Result<PathBuf, String>,
}

/// What the batch's thread sends.
pub(super) enum BatchMsg {
    /// Overall progress, the row being made and its file's name.
    Progress(f32, usize, String),
    Row(RowResult),
    Ended,
}

#[derive(Default)]
pub(super) struct BatchState {
    /// The Batch tab shows (not One video).
    pub tab: bool,
    pub file: Option<PathBuf>,
    pub columns: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    pub error: Option<String>,
    /// A variable's column, as picked (absent: matched by name; `None`: the project's value).
    pub map: HashMap<String, Option<String>>,
    pub folder: Option<PathBuf>,
    /// The row previewed (from 0), its picture and what it was made for.
    pub at: usize,
    preview: Option<Arc<RenderImage>>,
    preview_for: Option<(usize, u64, u64)>,
    pub running: Option<Running>,
    pub results: Vec<RowResult>,
    /// The last batch finished (the sheet shows how it went).
    pub finished: bool,
}

/// A data file's rows, each a column → value map.
pub(super) type Rows = Vec<Map<String, Value>>;

impl BatchState {
    /// The file's columns and rows, when one is read.
    pub fn data(&self) -> Option<(PathBuf, Vec<String>, Rows)> {
        let f = self.file.clone()?;
        (!self.rows.is_empty()).then(|| (f, self.columns.clone(), self.rows.clone()))
    }

    /// The preview's picture arrived (the one it replaced, to free).
    pub fn take_preview(&mut self, row: usize, img: Option<Arc<RenderImage>>) -> Option<Arc<RenderImage>> {
        if self.preview_for.is_some_and(|p| p.0 == row) {
            return std::mem::replace(&mut self.preview, img);
        }
        img
    }

    /// The column `v` takes its value from.
    fn column_of(&self, v: &Variable) -> Option<String> {
        match self.map.get(&v.name) {
            Some(c) => c.clone(),
            None => column_for(v, &self.columns),
        }
    }
}

/// A name for matching: lowercase, without spaces, `_` or `-`.
fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect()
}

/// The column matching `v` by its label or its name (ignoring case, spaces and `_`).
pub(super) fn column_for(v: &Variable, columns: &[String]) -> Option<String> {
    let (a, b) = (norm(&v.name), norm(&label_of(v)));
    columns
        .iter()
        .find(|c| {
            let n = norm(c);
            n == a || n == b
        })
        .cloned()
}

/// A JSON (an array of objects, or `{ "rows": [...] }`) or CSV file's columns and rows.
pub(super) fn read_rows(path: &std::path::Path) -> Result<(Vec<String>, Rows), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let json =
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) || text.trim_start().starts_with(['[', '{']);
    if json {
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("it isn't JSON ({e})"))?;
        return rows_of_json(&v);
    }
    let mut lines = csv_rows(&text).into_iter();
    let header = lines.next().ok_or("it's empty")?;
    let columns: Vec<String> = header.into_iter().map(|h| h.trim().to_string()).collect();
    let rows = lines
        .filter(|r| r.iter().any(|c| !c.trim().is_empty()))
        .map(|r| {
            columns
                .iter()
                .cloned()
                .zip(r.into_iter().map(Value::String).chain(std::iter::repeat(Value::String(String::new()))))
                .collect()
        })
        .collect();
    Ok((columns, rows))
}

/// Rows given as JSON: an array of objects (or `{ "rows": [...] }`); the columns, in first-seen
/// order.
pub(super) fn rows_of_json(v: &Value) -> Result<(Vec<String>, Rows), String> {
    let list = v.as_array().or_else(|| v.get("rows").and_then(Value::as_array)).ok_or("it isn't a list of rows")?;
    let rows: Vec<Map<String, Value>> = list.iter().filter_map(|r| r.as_object().cloned()).collect();
    let mut columns: Vec<String> = Vec::new();
    for r in &rows {
        for k in r.keys() {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
    }
    Ok((columns, rows))
}

/// CSV's rows and cells (quotes, doubled quotes, commas and line breaks inside quotes).
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let sep = if text.lines().next().is_some_and(|l| l.contains(';') && !l.contains(',')) { ';' } else { ',' };
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// Row `i`'s values by variable name (the variables whose column it has).
fn row_values(vars: &[Variable], cols: &HashMap<String, String>, row: &Map<String, Value>) -> BTreeMap<String, Value> {
    vars.iter()
        .filter_map(|v| {
            let raw = row.get(cols.get(&v.name)?)?;
            Some((v.name.clone(), super::variables_panel::value_from_row(v, raw)))
        })
        .collect()
}

/// Why a row can't be exported, before it's tried: a number that isn't one, a file that isn't
/// there.
fn row_problem(
    vars: &[Variable],
    values: &BTreeMap<String, Value>,
    media: &[Media],
    folder: &std::path::Path,
) -> Option<String> {
    for v in vars {
        let Some(val) = values.get(&v.name) else { continue };
        match v.kind {
            VariableKind::Number if lightair_render::variables::number_of(val).is_none() && !val.is_null() => {
                return Some(format!(
                    "{} is “{}”, not a number",
                    label_of(v),
                    lightair_render::variables::text_of(val)
                ));
            }
            VariableKind::Media => {
                let Some(s) = val.as_str().filter(|s| !s.is_empty()) else { continue };
                if media.iter().any(|m| m.id.to_string() == s) {
                    continue;
                }
                let p = PathBuf::from(s);
                let p = if p.is_absolute() { p } else { folder.join(p) };
                if !p.exists() {
                    return Some(format!("{s} isn’t in the folder"));
                }
            }
            _ => {}
        }
    }
    None
}

/// The pattern filled with a row's values (and `{{ row }}`), safe as a file's name.
fn name_of(pattern: &str, values: &BTreeMap<String, Value>, row: usize) -> String {
    let mut v = values.clone();
    v.insert("row".into(), serde_json::json!(row));
    let filled = lightair_render::variables::fill(pattern, &v);
    let safe = lightair_model::file_safe(filled.trim());
    if safe.trim().is_empty() { format!("Row {row}") } else { safe }
}

/// A batch to run: each row's values, its name; the canvas; the settings, range and folder.
pub(super) struct BatchJob {
    pub rows: Vec<BTreeMap<String, Value>>,
    pub pattern: String,
    pub folder: PathBuf,
    pub settings: ExportSettings,
    pub range: (u64, u64),
    /// Where relative media paths in the rows are (the data file's folder).
    pub base: PathBuf,
}

impl EditSession {
    // ------------------------------------------------------------ running

    /// Runs a batch: one export per row, on a thread of its own, each into the Library and the
    /// export queue; a row that fails says why and the rest go on.
    pub(super) fn run_batch(&mut self, job: BatchJob, cx: &mut Context<Self>) -> Result<usize, String> {
        if self.exporting.is_some() || self.comp.batch.running.is_some() {
            return Err("an export is running".into());
        }
        let (Some(p), Some(ws)) = (self.project.clone(), self.workspace.clone()) else {
            return Err("no project is open".into());
        };
        if job.rows.is_empty() {
            return Err("the batch has no rows".into());
        }
        let canvas = self.canvas;
        let stop = Arc::new(AtomicBool::new(false));
        let total = job.rows.len();
        self.comp.batch.running = Some(Running {
            total,
            done: 0,
            file: String::new(),
            progress: 0.0,
            started: Instant::now(),
            stop: stop.clone(),
        });
        self.comp.batch.results.clear();
        self.comp.batch.finished = false;
        self.exporting = Some(0.0);
        let tx = self.tx.clone();
        let _ = std::fs::create_dir_all(&job.folder);
        std::thread::Builder::new()
            .name("batch-export".into())
            .spawn(move || {
                let ext = job.settings.container.ext();
                let mut used: HashSet<PathBuf> = HashSet::new();
                for (i, values) in job.rows.iter().enumerate() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let n = i + 1;
                    let title = name_of(&job.pattern, values, n);
                    let shown = p
                        .variables
                        .iter()
                        .filter(|v| v.kind == VariableKind::Text)
                        .find_map(|v| values.get(&v.name))
                        .map(lightair_render::variables::text_of)
                        .unwrap_or_else(|| title.clone());
                    let out = (1..)
                        .map(|k| {
                            if k == 1 {
                                job.folder.join(format!("{title}.{ext}"))
                            } else {
                                job.folder.join(format!("{title} {k}.{ext}"))
                            }
                        })
                        .find(|o| !o.exists() && !used.contains(o))
                        .unwrap_or_else(|| job.folder.join(format!("{title}.{ext}")));
                    used.insert(out.clone());
                    let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Batch(BatchMsg::Progress(
                        i as f32 / total as f32,
                        n,
                        out.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
                    ))));
                    let result =
                        (|| {
                            if let Some(why) = row_problem(&p.variables, values, &p.media, &job.base) {
                                return Err(why);
                            }
                            // media paths given relative to the data file
                            let mut values = values.clone();
                            for v in p.variables.iter().filter(|v| v.kind == VariableKind::Media) {
                                if let Some(s) = values.get(&v.name).and_then(Value::as_str).map(str::to_string)
                                    && !s.is_empty()
                                    && !p.media.iter().any(|m| m.id.to_string() == s)
                                    && !std::path::Path::new(&s).is_absolute()
                                {
                                    values.insert(
                                        v.name.clone(),
                                        Value::String(job.base.join(s).to_string_lossy().into_owned()),
                                    );
                                }
                            }
                            let filled: Project = p.resolved(&values);
                            let c = filled
                                .canvas(canvas)
                                .or_else(|| filled.compound(canvas))
                                .ok_or("the canvas went missing")?;
                            let owned = Owned {
                                media: filled.media.clone(),
                                seq: c.sequence.clone(),
                                compounds: filled.compounds.clone(),
                                multicams: filled.multicams.clone(),
                                variables: filled.variables.clone(),
                                values: filled.values.clone(),
                            };
                            let progress = tx.clone();
                            let step = |f: f32| {
                                let _ = progress.send(Done::Comp(super::comp_ui::CompDone::Batch(
                                    BatchMsg::Progress((i as f32 + f) / total as f32, n, String::new()),
                                )));
                                !stop.load(Ordering::Relaxed)
                            };
                            // compositions: drawn frame-exact in a render process
                            let written = if super::render_process::needed(&owned.media) {
                                let job_of = super::render_process::Job {
                                    name: &title,
                                    media: &owned.media,
                                    seq: &owned.seq,
                                    compounds: &owned.compounds,
                                    multicams: &owned.multicams,
                                    variables: &owned.variables,
                                    values: &owned.values,
                                };
                                super::render_process::export(job_of, &out, &job.settings, job.range, step)?
                            } else {
                                let mut r = SequenceRenderer::new(owned.view()).map_err(|e| e.to_string())?;
                                r.export_with(&out, &job.settings, job.range, step).map_err(|e| e.to_string())?
                            };
                            let mut item = lightair_store::recordings::Item::new(
                                lightair_store::recordings::Kind::Export,
                                title.clone(),
                                vec![lightair_store::recordings::File::new(written.clone())],
                                chrono::Utc::now().timestamp_millis(),
                            );
                            item.duration_ms = Some(job.range.1.saturating_sub(job.range.0));
                            let _ = lightair_store::recordings::Index::add_to(&ws, item);
                            Ok(written)
                        })();
                    match &result {
                        Ok(path) => tracing::info!(path = %path.display(), row = n, "batch export done"),
                        Err(e) => tracing::warn!(error = %e, row = n, "batch export failed"),
                    }
                    let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Batch(BatchMsg::Row(RowResult {
                        row: n,
                        name: shown,
                        result,
                    }))));
                }
                let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Batch(BatchMsg::Ended)));
            })
            .map_err(|e| e.to_string())?;
        cx.notify();
        Ok(total)
    }

    /// The batch's news.
    pub(super) fn take_batch(&mut self, m: BatchMsg, cx: &mut Context<Self>) {
        match m {
            BatchMsg::Progress(f, row, file) => {
                self.exporting = Some(f);
                if let Some(r) = &mut self.comp.batch.running {
                    r.progress = f;
                    r.done = row.saturating_sub(1);
                    if !file.is_empty() {
                        r.file = file;
                    }
                }
            }
            BatchMsg::Row(r) => {
                self.exports_done.push(r.result.clone());
                self.comp.batch.results.push(r);
            }
            BatchMsg::Ended => {
                self.comp.batch.running = None;
                self.comp.batch.finished = true;
                self.exporting = None;
                self.studio.update(cx, |s, _| s.library_version += 1);
            }
        }
    }

    /// Each file and error of the last batch, for `editor.export.status`.
    pub(super) fn batch_files_json(&self) -> Value {
        Value::Array(
            self.comp
                .batch
                .results
                .iter()
                .map(|r| match &r.result {
                    Ok(f) => serde_json::json!({"row": r.row, "file": f}),
                    Err(e) => serde_json::json!({"row": r.row, "error": e}),
                })
                .collect(),
        )
    }

    /// The settings and folder Export has (its panel's, else the canvas's last).
    fn batch_settings(&self, cx: &App) -> (ExportSettings, PathBuf) {
        let settings = self
            .export_panel
            .as_ref()
            .map(|p| p.settings)
            .or_else(|| self.seq().and_then(|s| s.export))
            .unwrap_or_default()
            .fixed();
        let folder = self
            .comp
            .batch
            .folder
            .clone()
            .or_else(|| self.export_panel.as_ref().map(|p| p.folder.clone()))
            .or_else(|| crate::prefs::load_from(&crate::prefs::path()).editor.export_folder)
            .unwrap_or_else(|| self.studio.read(cx).recording_folder());
        (settings, folder)
    }

    /// The Remote API's batch: `{ rows: [...] | file, name, folder? }`, run as the Batch tab runs
    /// one. How many rows go.
    pub(super) fn api_batch(&mut self, b: &Value, cx: &mut Context<Self>) -> Result<usize, String> {
        let (columns, rows, base) = if let Some(file) = b.get("file").and_then(Value::as_str) {
            let path = PathBuf::from(file);
            let (c, r) = read_rows(&path).map_err(|e| format!("{file} can't be read: {e}"))?;
            (c, r, path.parent().map(std::path::Path::to_path_buf).unwrap_or_default())
        } else if let Some(rows) = b.get("rows") {
            let (c, r) = rows_of_json(rows)?;
            (c, r, self.workspace.clone().unwrap_or_default())
        } else {
            return Err("`batch` needs `rows` (a list of objects) or `file` (a JSON or CSV file)".into());
        };
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let cols: HashMap<String, String> =
            vars.iter().filter_map(|v| Some((v.name.clone(), column_for(v, &columns)?))).collect();
        let rows: Vec<BTreeMap<String, Value>> = rows.iter().map(|r| row_values(&vars, &cols, r)).collect();
        let pattern = b
            .get("name")
            .and_then(Value::as_str)
            .map(|n| n.rsplit_once('.').filter(|(_, e)| e.len() <= 4).map_or(n, |(s, _)| s).to_string())
            .unwrap_or_else(|| default_pattern(&vars));
        let (settings, mut folder) = self.batch_settings(cx);
        if let Some(f) = b.get("folder").and_then(Value::as_str) {
            folder = PathBuf::from(f);
        }
        let range = self.seq().map_or((0, 0), |s| s.export_range());
        self.run_batch(BatchJob { rows, pattern, folder, settings, range, base }, cx)
    }

    // ------------------------------------------------------------ the tab

    /// Keeps the tab's fields made and its preview asked for (where there's a window).
    pub(super) fn sync_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.comp.batch.tab || self.export_panel.is_none() {
            return;
        }
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        if !self.comp.inputs.contains_key("batch-pattern") {
            let pattern = default_pattern(&vars);
            let set: super::comp_ui::SetValue =
                std::rc::Rc::new(|_: &mut EditSession, _: Value, cx: &mut Context<EditSession>| cx.notify());
            self.want_text("batch-pattern", &pattern, "File name", set, window, cx);
        }
        // the preview: the canvas at the playhead with the row's values, off the window's thread
        let key = (self.comp.batch.at, self.revision, self.playhead);
        if self.comp.batch.rows.is_empty() || self.comp.batch.preview_for == Some(key) {
            return;
        }
        self.comp.batch.preview_for = Some(key);
        let values = self.batch_row_values(self.comp.batch.at);
        let Some(p) = self.project.clone() else { return };
        let (canvas, at, row, tx) = (self.canvas, self.playhead, self.comp.batch.at, self.tx.clone());
        std::thread::spawn(move || {
            let filled = p.resolved(&values);
            let picture = (|| {
                let c = filled.canvas(canvas).or_else(|| filled.compound(canvas))?;
                let owned = Owned {
                    media: filled.media.clone(),
                    seq: c.sequence.clone(),
                    compounds: filled.compounds.clone(),
                    multicams: filled.multicams.clone(),
                    variables: filled.variables.clone(),
                    values: filled.values.clone(),
                };
                let (w, h) = c.sequence.size;
                let size = (336, ((336.0 * h as f32 / w.max(1) as f32).round() as u32).max(2));
                let mut r = SequenceRenderer::new_with(owned.view(), Some(size)).ok()?;
                r.set_frame_source(super::compositions::source());
                let px = r.frame(at);
                let out = r.out_size();
                // BGRA, as the player's frames are
                image_of(px, out)
            })();
            let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Preview(row, picture)));
        });
    }

    /// Row `i`'s values by variable name, as the columns are matched now.
    fn batch_row_values(&self, i: usize) -> BTreeMap<String, Value> {
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let cols: HashMap<String, String> =
            vars.iter().filter_map(|v| Some((v.name.clone(), self.comp.batch.column_of(v)?))).collect();
        self.comp.batch.rows.get(i).map(|r| row_values(&vars, &cols, r)).unwrap_or_default()
    }

    fn batch_pattern(&self, cx: &App) -> String {
        self.comp.inputs.get("batch-pattern").map(|i| i.read(cx).value().to_string()).unwrap_or_default()
    }

    /// A file picked for the tab: read off the window's thread.
    fn pick_batch_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(file) = paths.into_iter().next() else { return };
            let read = {
                let file = file.clone();
                cx.background_executor().spawn(async move { read_rows(&file) }).await
            };
            let _ = this.update(cx, |this, cx| {
                let b = &mut this.comp.batch;
                b.file = Some(file);
                b.at = 0;
                b.preview_for = None;
                b.map.clear();
                b.finished = false;
                match read {
                    Ok((c, r)) => {
                        b.columns = c;
                        b.rows = r;
                        b.error = None;
                    }
                    Err(e) => {
                        b.columns.clear();
                        b.rows.clear();
                        b.error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Export N: every row into the queue.
    pub(super) fn start_batch(&mut self, only_failed: bool, cx: &mut Context<Self>) {
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let wanted: Vec<usize> = if only_failed {
            self.comp.batch.results.iter().filter(|r| r.result.is_err()).map(|r| r.row - 1).collect()
        } else {
            (0..self.comp.batch.rows.len()).collect()
        };
        let rows: Vec<BTreeMap<String, Value>> = wanted.iter().map(|i| self.batch_row_values(*i)).collect();
        let mut pattern = self.batch_pattern(cx);
        if pattern.trim().is_empty() {
            pattern = default_pattern(&vars);
        }
        let (settings, folder) = self.batch_settings(cx);
        let range = self.seq().map_or((0, 0), |s| s.export_range());
        let base = self
            .comp
            .batch
            .file
            .as_ref()
            .and_then(|f| f.parent())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        if let Err(e) = self.run_batch(BatchJob { rows, pattern, folder, settings, range, base }, cx) {
            self.note = Some(format!("The batch couldn’t start: {e}").into());
        }
        cx.notify();
    }

    /// One video | Batch, in the export sheet's head: the pill's colour follows the pick.
    pub(super) fn export_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let batch = self.comp.batch.tab;
        let busy = self.comp.batch.running.is_some() || self.export_panel.as_ref().is_some_and(|p| p.stop.is_some());
        let mut row = div().flex().gap(px(2.)).p(px(2.)).ml_3().rounded(px(8.)).bg(tok::bg_app());
        for (n, (name, on_batch)) in [("One video", false), ("Batch", true)].into_iter().enumerate() {
            let on = on_batch == batch;
            let id = ElementId::Name(SharedString::from(format!("exp-switch-{n}")));
            let now = Instant::now();
            let e = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
            let v = e.value(now);
            row = row.child(
                div()
                    .id(id)
                    .h(px(24.))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .bg(ui::motion::mix_color(tok::bg_app().opacity(0.0), tok::bg_selected(), v))
                    .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), v))
                    .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(!on && !busy, |d| d.cursor_pointer().hover(|d| d.text_color(tok::text())))
                    .child(name)
                    .child(ui::motion::ticking(e.moving(now)))
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.comp.batch.tab = on_batch;
                            cx.notify();
                        }))
                    }),
            );
        }
        row.into_any_element()
    }

    /// The export sheet on its Batch tab.
    pub(super) fn batch_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.export_panel.as_ref()?;
        let seq = self.seq()?;
        let b = &self.comp.batch;
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let media: Vec<Media> = self.project.as_ref().map(|p| p.media.clone()).unwrap_or_default();
        let (settings, folder) = self.batch_settings(cx);
        let running = b.running.is_some();
        let n = b.rows.len();
        let row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(px(30.))
                .child(div().flex_none().w(px(92.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex().flex_1().min_w_0().child(control))
        };
        let mut body = div()
            .id("exp-batch-body")
            .flex()
            .flex_col()
            .gap_2()
            .px_5()
            .py_4()
            .scroll_y("exp-batch-body")
            .flex_1()
            .min_h_0();

        if b.finished && !running {
            body = body.child(self.batch_results(cx));
        } else {
            let mut setup = div().relative().flex().flex_col().gap_2();
            // the data
            let data = match &b.file {
                Some(f) => div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .pl_2()
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .child(ui::icon("table").flex_none().size(px(13.)).text_color(tok::text_secondary()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(f.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(format!("{n} rows")),
                    )
                    .child(
                        Button::new("batch-file-change")
                            .label("Change…")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.pick_batch_file(cx))),
                    )
                    .into_any_element(),
                None => Button::new("batch-file")
                    .label("Choose a JSON or CSV file…")
                    .icon(ui::icon("table"))
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.pick_batch_file(cx)))
                    .into_any_element(),
            };
            setup = setup.child(row("Data", data));
            if let Some(e) = &b.error {
                setup = setup.child(
                    div()
                        .pl(px(104.))
                        .text_size(px(11.5))
                        .text_color(tok::error())
                        .child(format!("It can’t be read: {e}")),
                );
            }
            let out = settings.size_for(seq.size);
            let fps = settings.fps.unwrap_or(seq.fps);
            setup = setup.child(row(
                "Format",
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .child(div().flex_1().text_size(px(12.)).child(format!(
                        "{} · {}×{} · {} fps",
                        settings.container.name(),
                        out.0,
                        out.1,
                        fps_label(fps)
                    )))
                    .child(Button::new("batch-format").label("Change…").small().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.comp.batch.tab = false;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            ));
            // the columns, one row per variable
            if !vars.is_empty() {
                let matched = vars.iter().filter(|v| b.column_of(v).is_some()).count();
                setup = setup.child(section_title("Columns", None).justify_between().child(
                    div().text_size(px(11.)).font_weight(FontWeight::NORMAL).text_color(tok::text_tertiary()).child(
                        if b.file.is_some() { format!("{matched} of {} matched", vars.len()) } else { String::new() },
                    ),
                ));
                let values = self
                    .project
                    .as_ref()
                    .map(|p| lightair_render::variables::values_of(&p.variables, &p.values))
                    .unwrap_or_default();
                for v in &vars {
                    let col = b.column_of(v);
                    let project_value =
                        super::comp_ui::value_line(values.get(&v.name).unwrap_or(&Value::Null), v.kind, &media);
                    let me = cx.entity().downgrade();
                    let (columns, name) = (b.columns.clone(), v.name.clone());
                    let shown = col.clone().unwrap_or_else(|| format!("Project value: {project_value}"));
                    let menu = Button::new(SharedString::from(format!("batch-col-{}", v.name)))
                        .label(shown)
                        .small()
                        .outline()
                        .w_full()
                        .min_w_0()
                        .dropdown_caret(true)
                        .when(col.is_none(), |b| b.text_color(tok::text_tertiary()))
                        .dropdown_menu(move |mut menu, _, _| {
                            for c in &columns {
                                let (me, name, c) = (me.clone(), name.clone(), c.clone());
                                menu = menu.item(PopupMenuItem::new(c.clone()).on_click(move |_, _, cx| {
                                    let (name, c) = (name.clone(), c.clone());
                                    let _ = me.update(cx, |this, cx| {
                                        this.comp.batch.map.insert(name, Some(c));
                                        this.comp.batch.preview_for = None;
                                        cx.notify();
                                    });
                                }));
                            }
                            let (me, name) = (me.clone(), name.clone());
                            menu.separator().item(
                                PopupMenuItem::new(format!("Project value: {project_value}")).on_click(
                                    move |_, _, cx| {
                                        let name = name.clone();
                                        let _ = me.update(cx, |this, cx| {
                                            this.comp.batch.map.insert(name, None);
                                            this.comp.batch.preview_for = None;
                                            cx.notify();
                                        });
                                    },
                                ),
                            )
                        });
                    setup = setup.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .min_h(px(30.))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(150.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        ui::icon(kind_icon(v.kind))
                                            .flex_none()
                                            .size(px(13.))
                                            .text_color(tok::text_tertiary()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(tok::text_secondary())
                                            .child(label_of(v)),
                                    ),
                            )
                            .child(div().flex().flex_1().min_w_0().child(menu)),
                    );
                }
            }
            // the file names
            let pattern = self.batch_pattern(cx);
            let names: Vec<String> = (0..n).map(|i| name_of(&pattern, &self.batch_row_values(i), i + 1)).collect();
            let mut seen = HashSet::new();
            let dupes = names.iter().filter(|x| !seen.insert(x.as_str())).count();
            let me = cx.entity().downgrade();
            let var_names: Vec<String> = vars.iter().map(|v| v.name.clone()).collect();
            let insert = Button::new("batch-insert")
                .icon(ui::icon("plus"))
                .xsmall()
                .ghost()
                .tooltip("Insert a variable")
                .dropdown_menu(move |mut menu, _, _| {
                    for v in &var_names {
                        let (me, v) = (me.clone(), v.clone());
                        menu = menu.item(PopupMenuItem::new(v.clone()).on_click(move |_, window, cx| {
                            let v = v.clone();
                            let _ =
                                me.update(cx, |this, cx| this.append_pattern(&format!("{{{{ {v} }}}}"), window, cx));
                        }));
                    }
                    menu
                });
            let home = std::env::home_dir().unwrap_or_default();
            let shown_folder =
                folder.strip_prefix(&home).map_or(folder.display().to_string(), |p| format!("~/{}", p.display()));
            setup =
                setup
                    .child(section_title("File names", None))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(self.comp.inputs.get("batch-pattern").map(|i| {
                                div().flex_1().min_w_0().font_family(ui::MONO).child(TextInput::new(i).small())
                            }))
                            .child(insert),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.5))
                            .text_color(tok::text_tertiary())
                            .child(ui::icon("folder").size(px(12.)))
                            .child(div().flex_1().min_w_0().truncate().child(shown_folder))
                            .child(
                                div()
                                    .id("batch-folder")
                                    .flex_none()
                                    .text_color(tok::text_secondary())
                                    .cursor_pointer()
                                    .hover(|d| d.text_color(tok::text()))
                                    .child("Change…")
                                    .on_click(cx.listener(|_, _, window, cx| {
                                        let paths = cx.prompt_for_paths(PathPromptOptions {
                                            files: false,
                                            directories: true,
                                            multiple: false,
                                            prompt: Some("Export here".into()),
                                        });
                                        cx.spawn_in(window, async move |this, cx| {
                                            let Ok(Ok(Some(paths))) = paths.await else { return };
                                            let Some(dir) = paths.into_iter().next() else { return };
                                            let _ = this.update(cx, |this, cx| {
                                                this.comp.batch.folder = Some(dir);
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    })),
                            ),
                    );
            let dupe_line = div()
                .flex()
                .items_center()
                .gap_2()
                .child(ui::icon("triangle-alert").flex_none().size(px(13.)).text_color(tok::warn()))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child(format!("{dupes} row{} make the same name.", if dupes == 1 { "" } else { "s" })),
                )
                .child(
                    Button::new("batch-rownum")
                        .label("Add row number")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| this.append_pattern("-{{ row }}", window, cx))),
                );
            setup = setup.child(ui::motion::reveal("batch-dupes", 8.0, dupes > 0, move || div().child(dupe_line)));
            // the preview
            if n > 0 {
                let at = b.at.min(n - 1);
                let name = names.get(at).cloned().unwrap_or_default();
                let ext = settings.container.ext();
                setup =
                    setup.child(section_title("Preview", None)).child(
                        div()
                            .flex()
                            .gap_4()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(168.))
                                    .h(px(94.))
                                    .rounded(px(6.))
                                    .overflow_hidden()
                                    .bg(rgb(0x101012))
                                    .border_1()
                                    .border_color(tok::border())
                                    .children(b.preview.clone().map(|i| {
                                        img(ImageSource::Render(i)).size_full().object_fit(ObjectFit::Contain)
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .min_w_0()
                                    .pt_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                ui::icon_button("batch-prev", "chevron-left", tok::text_secondary())
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.comp.batch.at = at.saturating_sub(1);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(format!("Row {}", at + 1)),
                                            )
                                            .child(
                                                ui::icon_button("batch-next", "chevron-right", tok::text_secondary())
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.comp.batch.at = (at + 1).min(n - 1);
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .pl_1()
                                            .text_size(px(11.5))
                                            .font_family(ui::MONO)
                                            .text_color(tok::text_secondary())
                                            .child(format!("{name}.{ext}")),
                                    )
                                    .child(div().pl_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(
                                        format!("At the playhead, {}", super::comp_ui::short_len(self.playhead)),
                                    )),
                            ),
                    );
            }
            // running: the set-up stays, greyed and not editable
            if running {
                setup = setup.opacity(0.45).child(div().absolute().inset_0().occlude());
            }
            body = body.child(setup);
        }

        // the footer
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .bg(tok::bg_app().opacity(0.35));
        let failed = b.results.iter().filter(|r| r.result.is_err()).count();
        let footer = if let Some(r) = &b.running {
            let f = r.progress.clamp(0.0, 1.0);
            let e = r.started.elapsed().as_secs_f32();
            let left = (f > 0.02).then(|| format!(" · {} left", left_text(((e / f - e).max(0.0)) as u64)));
            footer
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child(div().flex_none().child(format!(
                                    "Exporting {} of {} ·",
                                    (r.done + 1).min(r.total),
                                    r.total
                                )))
                                .child(div().min_w_0().truncate().font_family(ui::MONO).child(r.file.clone()))
                                .children(left.map(|l| div().flex_none().child(l))),
                        )
                        .child(progress_bar(f, "batch-bar")),
                )
                .child(Button::new("batch-stop").label("Stop").small().ghost().on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(r) = &this.comp.batch.running {
                            r.stop.store(true, Ordering::Relaxed);
                        }
                        cx.notify();
                    },
                )))
        } else if b.finished {
            let reveal_to = folder.clone();
            footer
                .child(
                    Button::new("batch-reveal")
                        .label(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" })
                        .small()
                        .ghost()
                        .on_click(move |_, _, _| {
                            let _ = lightair_platform::files::reveal(&reveal_to);
                        }),
                )
                .child(div().flex_1())
                .when(failed > 0, |d| {
                    d.child(
                        Button::new("batch-again")
                            .label(format!("Export {failed} again"))
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.start_batch(true, cx))),
                    )
                })
                .child(Button::new("batch-done").label("Done").small().primary().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.comp.batch.finished = false;
                        this.export_panel = None;
                        cx.notify();
                    },
                )))
        } else {
            let len = seq.export_range();
            let each = len.1.saturating_sub(len.0);
            let size = settings.estimate(seq.size, seq.fps, each).map(|e| e * n as u64);
            footer
                .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_tertiary()).child(
                    if n == 0 {
                        "Choose the rows first".to_string()
                    } else {
                        format!(
                            "{n} videos · {} each{}",
                            super::comp_ui::short_len(each),
                            size.map_or(String::new(), |s| format!(" · about {}", megabytes(s)))
                        )
                    },
                ))
                .child(Button::new("batch-cancel").label("Cancel").small().ghost().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.export_panel = None;
                        cx.notify();
                    },
                )))
                .child(
                    Button::new("batch-go")
                        .label(format!("Export {n}"))
                        .small()
                        .primary()
                        .disabled(n == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.start_batch(false, cx))),
                )
        };

        let _ = panel;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.6))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if this.comp.batch.running.is_none() {
                            this.export_panel = None;
                            cx.notify();
                        }
                    }),
                )
                .child(
                    div()
                        .id("export-panel")
                        .flex()
                        .flex_col()
                        .w(px(500.))
                        .max_h(relative(0.9))
                        .overflow_hidden()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            let idle = this.comp.batch.running.is_none();
                            match ev.keystroke.key.as_str() {
                                "escape" if idle => this.export_panel = None,
                                "enter" if idle && !this.comp.batch.finished && !this.comp.batch.rows.is_empty() => {
                                    this.start_batch(false, cx)
                                }
                                _ => return,
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(48.))
                                .px_5()
                                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Export"))
                                .child(self.export_switch(cx))
                                .child(div().flex_1())
                                .when(!running, |d| {
                                    d.child(ui::icon_button("exp-x", "x", tok::text_tertiary()).on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.export_panel = None;
                                            cx.notify();
                                        },
                                    )))
                                }),
                        )
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    /// How the batch went: how many exported, a bar split by outcome, and each row that didn't
    /// with why (Show previews it in the Variables panel).
    fn batch_results(&self, cx: &mut Context<Self>) -> Div {
        let b = &self.comp.batch;
        let ok = b.results.iter().filter(|r| r.result.is_ok()).count();
        let failed: Vec<RowResult> = b.results.iter().filter(|r| r.result.is_err()).cloned().collect();
        let total = (ok + failed.len()).max(1);
        let mut out = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::icon("circle-check").size(px(16.)).text_color(tok::ok()))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(format!("{ok} exported")))
                    .when(!failed.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(tok::text_tertiary())
                                .child(format!("{} didn’t", failed.len())),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .overflow_hidden()
                    .bg(tok::bg_raised())
                    .child(div().h_full().bg(tok::ok()).w(relative(ok as f32 / total as f32)))
                    .child(div().h_full().bg(tok::error()).w(relative(failed.len() as f32 / total as f32))),
            );
        if !failed.is_empty() {
            let mut list = div().flex().flex_col().gap_2();
            for r in failed.iter() {
                let row = r.row;
                list = list.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .px(px(10.))
                        .py_2()
                        .rounded(px(6.))
                        .bg(tok::bg_raised())
                        .child(ui::icon("triangle-alert").flex_none().mt(px(1.)).size(px(14.)).text_color(tok::error()))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(11.))
                                                .font_family(ui::MONO)
                                                .text_color(tok::text_tertiary())
                                                .child(format!("Row {row}")),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(r.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(tok::text_secondary())
                                        .child(r.result.clone().err().unwrap_or_default()),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("batch-show-{row}")))
                                .label("Show")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.export_panel = None;
                                    this.preview_row(row - 1, cx);
                                    this.show_pane("editor-variables", cx);
                                })),
                        ),
                );
            }
            out = out.child(section_title("Didn’t export", Some(failed.len()))).child(list);
        }
        out
    }

    /// Text added to the end of the file name pattern.
    fn append_pattern(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.comp.inputs.get("batch-pattern").cloned() {
            let now = i.read(cx).value().to_string();
            i.update(cx, |s, cx| s.set_value(format!("{now}{text}"), window, cx));
        }
        cx.notify();
    }
}

/// The pattern a batch starts with: its first text variable's.
fn default_pattern(vars: &[Variable]) -> String {
    vars.iter()
        .find(|v| v.kind == VariableKind::Text)
        .map_or("{{ row }}".to_string(), |v| format!("{{{{ {} }}}}", v.name))
}

/// A 4 px bar whose fill eases toward `f` (FAST).
fn progress_bar(f: f32, id: &'static str) -> AnyElement {
    let now = Instant::now();
    let e = ui::motion::remembered(&ElementId::Name(id.into()), f, now);
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(tok::bg_raised())
        .child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(e.value(now).clamp(0.0, 1.0))))
        .child(ui::motion::ticking(e.moving(now)))
        .into_any_element()
}

/// "22 min left", "40 s left".
fn left_text(s: u64) -> String {
    if s >= 90 { format!("{} min", (s + 30) / 60) } else { format!("{s} s") }
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}
