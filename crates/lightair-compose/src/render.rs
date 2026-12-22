//! `lightair render`: a project or a composition rendered from the command line, with no window
//! (docs/plans/editor-compositions.md §3.4). The same binary as the app: `lightair_app::run()`
//! hands its arguments to [`render_main`] when the first one is `render`.
//!
//! ```text
//! lightair render <project.json | composition folder | index.html>
//!   [-o OUT] [--canvas NAME] [--preset NAME | --codec h264|hevc|prores|prores4444|vp9|av1|png|gif]
//!   [--alpha] [--range 2s..8s] [--still 3.5s] [--variables values.json|'{"k":"v"}']
//!   [--batch rows.json|rows.csv --name "{{title}}.mp4"] [--workers N] [--check] [--json] [--force]
//! ```
//!
//! `--compare VIDEO[@MS]` (a recorded widget's folder; when the video began in its take): its frames beside the picture recorded of it on
//! air (`LIGHTAIR_TAKE_BOTH` in a test copy records both), and how far apart they are.
//!
//! Exit codes: 0 done; 1 the render failed (a frame's gate timed out, the encoder failed); 2 the
//! command or its input is wrong; 3 the composition has lint errors (`--force` renders it anyway); 4 `--check` found frames
//! that differ by more than rasterising noise (a few edge pixels a few levels apart, reported but passed).

use crate::source::CompositionSource;
use lightair_composition as comp;
use lightair_render::exporter::{ExportSettings, PRESETS};
use lightair_render::seqrender::SequenceRenderer;
use lightair_render::sequence::{CompositionInfo, InnerAudio, Media, MediaKind, Project, Variable, VariableKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const USAGE: &str = "usage: lightair render <project.json | composition folder | index.html>
  [-o OUT] [--canvas NAME] [--preset NAME | --codec h264|hevc|prores|prores4444|vp9|av1|png|gif]
  [--alpha] [--range 2s..8s] [--still 3.5s] [--variables values.json]
  [--batch rows.json|rows.csv --name \"{{title}}.mp4\"] [--workers N] [--check] [--json] [--force]";

#[derive(Debug, Default)]
struct Args {
    input: PathBuf,
    out: Option<PathBuf>,
    canvas: Option<String>,
    preset: Option<String>,
    codec: Option<String>,
    alpha: bool,
    range: Option<(u64, u64)>,
    still: Option<u64>,
    variables: Option<String>,
    batch: Option<PathBuf>,
    name: Option<String>,
    workers: Option<usize>,
    check: bool,
    compare: Option<PathBuf>,
    json: bool,
    /// Render although lint found errors.
    force: bool,
    /// Export settings exactly (a JSON file of `ExportSettings`), as the Editor's export sheet
    /// chose them: over `--preset` and `--codec`.
    settings: Option<PathBuf>,
    /// Run by the app for one of its exports, with this folder of its own (`--job`): stops when
    /// stdin closes (the app stopped the export, or is gone), and the folder goes then.
    job: Option<PathBuf>,
}

/// A time on the command line: `3.5s`, `3.5`, `1500ms`, `1:02.5`, in ms.
fn parse_time(s: &str) -> Option<u64> {
    let s = s.trim();
    let secs = if let Some(ms) = s.strip_suffix("ms") {
        ms.trim().parse::<f64>().ok()? / 1000.0
    } else if s.contains(':') {
        s.split(':')
            .try_fold(0.0, |acc, part| part.trim_end_matches('s').parse::<f64>().ok().map(|v| acc * 60.0 + v))?
    } else {
        s.trim_end_matches('s').parse::<f64>().ok()?
    };
    (secs >= 0.0).then(|| (secs * 1000.0).round() as u64)
}

fn parse(args: Vec<String>) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = args.into_iter().skip_while(|x| x == "render");
    let need =
        |it: &mut dyn Iterator<Item = String>, flag: &str| it.next().ok_or_else(|| format!("{flag} needs a value"));
    while let Some(x) = it.next() {
        match x.as_str() {
            "-o" | "--output" | "--out" => a.out = Some(need(&mut it, &x)?.into()),
            "--canvas" => a.canvas = Some(need(&mut it, &x)?),
            "--preset" => a.preset = Some(need(&mut it, &x)?),
            "--codec" => a.codec = Some(need(&mut it, &x)?.to_ascii_lowercase()),
            "--alpha" => a.alpha = true,
            "--range" => {
                let v = need(&mut it, &x)?;
                let (from, to) = v.split_once("..").ok_or("--range is FROM..TO, as 2s..8s")?;
                let from =
                    if from.is_empty() { 0 } else { parse_time(from).ok_or("--range: a time like 2s or 1500ms")? };
                let to = if to.is_empty() { u64::MAX } else { parse_time(to).ok_or("--range: a time like 8s")? };
                a.range = Some((from, to));
            }
            "--still" => a.still = Some(parse_time(&need(&mut it, &x)?).ok_or("--still: a time like 3.5s")?),
            "--variables" | "--variables-file" => a.variables = Some(need(&mut it, &x)?),
            "--batch" => a.batch = Some(need(&mut it, &x)?.into()),
            "--name" => a.name = Some(need(&mut it, &x)?),
            "--workers" => a.workers = Some(need(&mut it, &x)?.parse().map_err(|_| "--workers takes a number")?),
            "--check" => a.check = true,
            "--compare" => a.compare = Some(need(&mut it, &x)?.into()),
            "--json" => a.json = true,
            "--settings" => a.settings = Some(need(&mut it, &x)?.into()),
            "--job" => a.job = Some(need(&mut it, &x)?.into()),
            "--force" => a.force = true,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ if a.input.as_os_str().is_empty() => a.input = x.into(),
            _ => return Err(format!("one input only ({x}?)")),
        }
    }
    if a.input.as_os_str().is_empty() {
        return Err("what to render?".into());
    }
    Ok(a)
}

/// What the command says: plain lines on stderr, or JSON lines on stdout (`--json`).
struct Say {
    json: bool,
}

impl Say {
    fn event(&self, v: Value, text: impl FnOnce() -> String) {
        if self.json {
            // (nobody reading any more isn't an error: `println!` would panic)
            let _ = writeln!(std::io::stdout(), "{v}");
        } else {
            let _ = writeln!(std::io::stderr(), "{}", text());
        }
    }

    fn error(&self, message: &str) {
        self.event(json!({ "event": "error", "message": message }), || format!("error: {message}"));
    }
}

/// Set when the app that runs this render wants it stopped, or is gone (`--job`).
static STOP: AtomicBool = AtomicBool::new(false);

/// How long a stopped render has to clear up before the process ends anyway.
const STOPS_WITHIN: std::time::Duration = std::time::Duration::from_secs(4);

/// Stops the render when stdin closes; `job` goes with it.
fn stop_with_the_app(job: PathBuf) {
    let watch = move || {
        let mut unread = [0u8; 64];
        while matches!(std::io::stdin().read(&mut unread), Ok(n) if n > 0) {}
        STOP.store(true, Ordering::Release);
        std::thread::sleep(STOPS_WITHIN);
        let _ = std::fs::remove_dir_all(&job);
        std::process::exit(1);
    };
    let _ = std::thread::Builder::new().name("render-stop".into()).spawn(watch);
}

/// Sets its flag when it goes, also when what it's in panics.
struct Done(Arc<AtomicBool>);

impl Drop for Done {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Runs `lightair render` (the arguments after `render`) on this thread, which must be the
/// process's main thread: Chromium is pumped here while a worker thread renders. Its exit code.
pub fn render_main(args: Vec<String>) -> i32 {
    lightair_web::preload();
    let args = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("error: {e}");
            }
            eprintln!("{USAGE}");
            return if e.is_empty() { 0 } else { 2 };
        }
    };
    lightair_web::set_deterministic();
    let profile = std::env::temp_dir().join(format!("lightair-render-{}", std::process::id()));
    lightair_web::set_profile_dir(profile.clone());
    let done = Arc::new(AtomicBool::new(false));
    let job = args.job.clone();
    if let Some(job) = &job {
        stop_with_the_app(job.clone());
    }
    let d = Done(done.clone());
    let worker = std::thread::Builder::new().name("render".into()).spawn(move || {
        let _done = d;
        run(&args)
    });
    let Ok(worker) = worker else { return 1 };
    crate::pump_until(|| done.load(Ordering::Acquire));
    let code = worker.join().unwrap_or(1);
    // pages close
    let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
    crate::pump_until(|| std::time::Instant::now() > until);
    let _ = std::fs::remove_dir_all(&profile);
    if let Some(job) = job.filter(|_| STOP.load(Ordering::Acquire)) {
        let _ = std::fs::remove_dir_all(job);
    }
    code
}

/// A declared variable as the model keeps it: HyperFrames' kinds onto Lightair's.
pub fn variable_of(d: &comp::VariableDecl) -> Variable {
    let kind = match d.kind.to_ascii_lowercase().as_str() {
        "number" | "int" | "integer" | "float" => VariableKind::Number,
        "color" | "colour" => VariableKind::Colour,
        "image" | "video" | "audio" | "media" | "file" => VariableKind::Media,
        "boolean" | "bool" | "toggle" => VariableKind::Toggle,
        "enum" | "select" | "choice" => VariableKind::Choice,
        _ => VariableKind::Text,
    };
    Variable {
        name: d.name.clone(),
        label: if d.label == d.name { String::new() } else { d.label.clone() },
        kind,
        default: d.default.clone(),
        choices: d.options.clone(),
    }
}

/// A composition (its folder or HTML file) as a medium.
pub fn composition_media(path: &Path) -> Result<Media, String> {
    // a widget from a raw take
    let folder = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    if let Some(m) = Media::recorded_widget(folder) {
        return Ok(m);
    }
    let c = comp::open(path).map_err(|e| e.to_string())?;
    let folder = c.index.parent().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf());
    let index = c.index.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "index.html".into());
    let hash = comp::hash(&folder).map_err(|e| e.to_string())?;
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Composition".into());
    let info = CompositionInfo {
        index,
        fps: c.fps,
        variables: c.variables.iter().map(variable_of).collect(),
        audio: c
            .audio
            .iter()
            .map(|a| InnerAudio {
                path: a.path.clone(),
                start_s: a.start_s,
                duration_s: a.duration_s,
                media_start_s: a.media_start_s,
                rate: a.rate,
                volume: a.volume,
                fade_in_s: a.fade_in_s,
                fade_out_s: a.fade_out_s,
                looped: a.looped,
            })
            .collect(),
        hash,
        ..Default::default()
    };
    // (built through its JSON form: fields this crate doesn't set keep their defaults)
    let m = json!({
        "id": lightair_model::Id::new(),
        "name": name,
        "kind": "composition",
        "path": folder,
        "duration_ms": (c.duration_s * 1000.0).round().max(1.0) as u64,
        "width": c.width,
        "height": c.height,
        "composition": info,
    });
    serde_json::from_value(m).map_err(|e| e.to_string())
}

/// A project of one canvas the composition's size and rate, the composition on it from 0 to its
/// end, its variables the project's (so values given to the project reach it).
pub fn composition_project(media: Media) -> Project {
    let info = media.composition.clone().unwrap_or_default();
    let mut p = Project::new(&media.name, (media.width.max(2), media.height.max(2)), 30);
    p.canvases[0].sequence.fps = info.fps.0 as f64 / info.fps.1.max(1) as f64;
    p.variables = info.variables.clone();
    let id = p.add_media(media);
    let mut seq = p.first_mut();
    seq.place(id, 0, None);
    p
}

/// Renders a composition with `values` into a video with alpha at `out` (ProRes 4444 on macOS,
/// VP9 WebM elsewhere, unless `settings` says otherwise): a bake. Call it from any thread but the
/// one pumping Chromium; `progress(fraction)` returns false to stop. Where it went.
pub fn bake(
    media: &Media,
    values: &BTreeMap<String, Value>,
    out: &Path,
    settings: Option<ExportSettings>,
    source: &CompositionSource,
    progress: impl FnMut(f32) -> bool,
) -> Result<PathBuf, String> {
    let project = composition_project(media.clone()).resolved(values);
    let settings = settings.unwrap_or_else(|| {
        let name = if cfg!(target_os = "macos") { "ProRes 4444 (transparent)" } else { "WebM (transparent)" };
        let mut s = preset(name).unwrap_or_default();
        s.alpha = true;
        s.audio = None;
        s
    });
    let mut r = SequenceRenderer::new(project.first()).map_err(|e| e.to_string())?;
    r.set_frame_source(Some(Arc::new(source.clone())));
    let range = project.first().seq.export_range();
    r.export_with(out, &settings, range, progress).map_err(|e| e.to_string())
}

fn preset(name: &str) -> Option<ExportSettings> {
    let n = name.to_ascii_lowercase();
    PRESETS
        .iter()
        .find(|(p, _, _)| p.to_ascii_lowercase() == n)
        .or_else(|| PRESETS.iter().find(|(p, _, _)| p.to_ascii_lowercase().starts_with(&n)))
        .map(|(_, _, s)| *s)
}

/// The export settings: `--preset`, `--codec`, the canvas's own, or what the output's extension
/// asks for.
fn settings_for(a: &Args, canvas: Option<ExportSettings>, out: Option<&Path>) -> Result<ExportSettings, String> {
    let named = |n: &str| preset(n).ok_or_else(|| format!("no preset \"{n}\""));
    if let Some(file) = &a.settings {
        let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        return serde_json::from_slice::<ExportSettings>(&bytes).map_err(|e| format!("--settings: {e}"));
    }
    let mut s = if let Some(p) = &a.preset {
        named(p)?
    } else if let Some(c) = &a.codec {
        named(match c.as_str() {
            "h264" | "avc" => "Standard",
            "hevc" | "h265" if a.alpha => "HEVC (transparent)",
            "hevc" | "h265" => "Small file",
            "prores" if a.alpha => "ProRes 4444 (transparent)",
            "prores" => "ProRes 422 HQ",
            "prores4444" => "ProRes 4444 (transparent)",
            "vp9" | "webm" if a.alpha => "WebM (transparent)",
            "vp9" | "webm" => "Web (WebM)",
            "av1" => "AV1",
            "png" => "PNG frames",
            "gif" => "GIF",
            "ffv1" => "Archive",
            other => return Err(format!("no codec \"{other}\"")),
        })?
    } else if let Some(ext) = out.and_then(|o| o.extension()).and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) {
        named(match ext.as_str() {
            "mov" if a.alpha => "ProRes 4444 (transparent)",
            "mov" => "ProRes 422 HQ",
            "webm" if a.alpha => "WebM (transparent)",
            "webm" => "Web (WebM)",
            "gif" => "GIF",
            "png" => "PNG frames",
            "mkv" => "Archive",
            "wav" => "Audio (WAV)",
            "flac" => "Audio (FLAC)",
            "m4a" => "Podcast",
            _ => "Standard",
        })?
    } else if let Some(c) = canvas {
        c
    } else {
        named(if a.alpha {
            if cfg!(target_os = "macos") { "ProRes 4444 (transparent)" } else { "WebM (transparent)" }
        } else {
            "Standard"
        })?
    };
    if a.alpha {
        s.alpha = true;
        if !s.alpha_possible() {
            return Err(format!(
                "{} {} can't keep transparency: --codec prores4444, hevc or vp9",
                s.container.name(),
                s.video.name()
            ));
        }
    }
    Ok(s.fixed())
}

/// `{{key}}` and `{key}` in `pattern` filled from `row` (path separators taken out of values).
fn fill_name(pattern: &str, row: &BTreeMap<String, Value>) -> String {
    let mut out = pattern.to_string();
    for (k, v) in row {
        let text = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let safe: String = text.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '\0') { '-' } else { c }).collect();
        let safe = safe.trim_start_matches('.').to_string();
        for p in [format!("{{{{{k}}}}}"), format!("{{{{ {k} }}}}"), format!("{{{k}}}")] {
            out = out.replace(&p, &safe);
        }
    }
    out
}

/// Rows of values: a JSON array of objects, or CSV with a header row.
fn read_rows(path: &Path) -> Result<Vec<BTreeMap<String, Value>>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).into_owned();
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
        let mut lines = csv(&text).into_iter();
        let header = lines.next().ok_or("the CSV is empty")?;
        return Ok(lines
            .filter(|r| r.iter().any(|c| !c.is_empty()))
            .map(|r| header.iter().cloned().zip(r.into_iter().map(Value::String)).collect())
            .collect());
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let rows = v.as_array().ok_or("the batch file is a JSON array of objects")?;
    rows.iter()
        .map(|r| {
            r.as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .ok_or_else(|| "each row is an object".to_string())
        })
        .collect()
}

/// CSV's records (quoted fields, doubled quotes, line breaks inside quotes).
fn csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (c, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn read_values(v: &str) -> Result<BTreeMap<String, Value>, String> {
    let text = if v.trim_start().starts_with('{') {
        v.to_string()
    } else {
        std::fs::read_to_string(v).map_err(|e| format!("{v}: {e}"))?
    };
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("--variables: {e}"))?;
    Ok(v.as_object().ok_or("--variables is a JSON object")?.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn run(a: &Args) -> i32 {
    let say = Say { json: a.json };
    match run_inner(a, &say) {
        Ok(code) => code,
        Err((code, message)) => {
            say.error(&message);
            code
        }
    }
}

fn run_inner(a: &Args, say: &Say) -> Result<i32, (i32, String)> {
    let bad = |e: String| (2, e);
    let is_project = a.input.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let project = if is_project {
        let bytes = std::fs::read(&a.input).map_err(|e| bad(format!("{}: {e}", a.input.display())))?;
        serde_json::from_slice::<Project>(&bytes).map_err(|e| bad(format!("{}: {e}", a.input.display())))?
    } else {
        // a composition: its lint errors stop the render (a recorded widget's page isn't one)
        let recorded = lightair_widgets::take::Recorded::read(&a.input).is_some();
        let problems = if recorded { Vec::new() } else { comp::lint_path(&a.input).map_err(|e| bad(e.to_string()))? };
        let mut errors = 0;
        for p in &problems {
            let error = p.severity == comp::Severity::Error;
            errors += error as usize;
            say.event(json!({ "event": "problem", "problem": p }), || {
                format!("{}: line {}: {} ({})", if error { "error" } else { "warning" }, p.line, p.message, p.rule)
            });
        }
        if errors > 0 && !a.force {
            say.error("the composition has lint errors (--force renders it anyway)");
            return Ok(3);
        }
        composition_project(composition_media(&a.input).map_err(bad)?)
    };
    let canvas = match &a.canvas {
        Some(name) => project
            .canvases
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| bad(format!("no canvas \"{name}\"")))?,
        None => &project.canvases[0],
    };
    let canvas_id = canvas.id;
    let base = a.variables.as_deref().map(read_values).transpose().map_err(bad)?.unwrap_or_default();
    let source = CompositionSource::new();
    if let Some(w) = a.workers {
        source.set_export_pages(w);
    }
    if let Some(video) = &a.compare {
        let text = video.to_string_lossy().into_owned();
        let (video, began) = match text.rsplit_once('@').and_then(|(v, ms)| Some((v, ms.parse::<f64>().ok()?))) {
            Some((v, ms)) => (PathBuf::from(v), ms),
            None => (video.clone(), 0.0),
        };
        return compare_with(&project, (&video, began), a.out.as_deref(), &source, say);
    }
    if a.check {
        return check(&project, canvas_id, &base, say);
    }
    let rows = match &a.batch {
        Some(file) => {
            read_rows(file).map_err(bad)?.into_iter().map(|r| base.clone().into_iter().chain(r).collect()).collect()
        }
        None => vec![base.clone()],
    };
    if a.batch.is_some() && a.name.is_none() && rows.len() > 1 {
        return Err(bad("--batch needs --name, as \"{{title}}.mp4\"".into()));
    }
    let stem = a.input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "render".into());
    let mut failed = 0;
    for (i, row) in rows.iter().enumerate() {
        let resolved = project.resolved(row);
        let seq = resolved.seq(canvas_id).ok_or_else(|| bad("no such canvas".into()))?;
        let out = match (&a.name, &a.out) {
            (Some(n), Some(dir)) if a.batch.is_some() => dir.join(fill_name(n, row)),
            (Some(n), None) => PathBuf::from(fill_name(n, row)),
            (_, Some(o)) => o.clone(),
            (None, None) if a.still.is_some() => PathBuf::from(format!("{stem}.png")),
            (None, None) => PathBuf::from(&stem),
        };
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut r = SequenceRenderer::new(seq).map_err(|e| (1, e.to_string()))?;
        r.set_frame_source(Some(Arc::new(source.clone())));
        if let Some(t) = a.still {
            if !lightair_render::face_blur::prepare_at(seq, t) {
                return Err((1, "the faces to blur couldn't be found".into()));
            }
            let rgba = r.frame(t);
            let size = seq.seq.size;
            let out = if out.extension().is_none() { out.with_extension("png") } else { out };
            write_png(&out, size, &rgba).map_err(|e| (1, format!("{}: {e}", out.display())))?;
            say.event(json!({ "event": "done", "row": i, "output": out }), || format!("{}", out.display()));
            continue;
        }
        let settings =
            settings_for(a, seq.seq.export, Some(&out).filter(|o| o.extension().is_some()).map(|o| o.as_path()))
                .map_err(bad)?;
        let (from, to) = seq.seq.export_range();
        let range = a.range.map_or((from, to), |(f, t)| (f, t.min(seq.seq.duration_ms())));
        say.event(json!({ "event": "start", "row": i, "output": settings.target(&out) }), || {
            format!(
                "rendering {} ({} {})",
                settings.target(&out).display(),
                settings.container.name(),
                settings.video.name()
            )
        });
        let mut last = -1i32;
        let started = std::time::Instant::now();
        let result = r.export_with(&out, &settings, range, |f| {
            let pct = (f * 100.0) as i32;
            if pct != last {
                last = pct;
                say.event(json!({ "event": "progress", "row": i, "fraction": f }), || format!("  {pct}%"));
            }
            !STOP.load(Ordering::Acquire)
        });
        match result {
            Ok(path) => say.event(
                json!({ "event": "done", "row": i, "output": path, "seconds": started.elapsed().as_secs_f64() }),
                || format!("{} in {:.1} s", path.display(), started.elapsed().as_secs_f64()),
            ),
            Err(e) => {
                failed += 1;
                say.event(json!({ "event": "error", "row": i, "message": e.to_string() }), || format!("error: {e}"));
            }
        }
    }
    Ok(if failed > 0 { 1 } else { 0 })
}

fn write_png(path: &Path, size: (u32, u32), rgba: &[u8]) -> Result<(), String> {
    if rgba.len() != size.0 as usize * size.1 as usize * 4 {
        return Err("no frame was drawn".into());
    }
    // premultiplied to straight alpha, as PNG holds it
    let mut straight = rgba.to_vec();
    for p in straight.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut w| w.write_image_data(&straight)).map_err(|e| e.to_string())
}

/// `--compare`: a recorded widget's frames beside the picture recorded of it, at the lag (frames)
/// where they're closest: a page's picture reaches the program a few frames after what it was
/// handed. Both over grey, so what's see-through counts as it shows. With `-o FOLDER`, the
/// furthest frames as pictures: recorded, drawn again.
fn compare_with(
    project: &Project,
    (video, began): (&Path, f64),
    out: Option<&Path>,
    source: &CompositionSource,
    say: &Say,
) -> Result<i32, (i32, String)> {
    use lightair_render::{FrameRequest, FrameSource};
    let media = project.media.first().ok_or((2, "nothing to compare".to_string()))?;
    let size = (media.width, media.height);
    let fps = media.composition.as_ref().map_or(60.0, |c| c.fps.0 as f64 / c.fps.1.max(1) as f64);
    let values = lightair_render::variables::composition_values(
        media,
        &lightair_render::sequence::Clip::new(media.id, 0, media.duration_ms),
        &Default::default(),
    );
    let n = (media.duration_ms as f64 / 1000.0 * fps) as usize;
    // (the page's premultiplied as encoded, the recorded as light)
    let light = |c: f64| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let coded = |c: f64| if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    let straight: Vec<u8> = (0..=255u32)
        .flat_map(|a| (0..=255u32).map(move |c| (a, c)))
        .map(|(a, c)| (coded((light(c as f64 / 255.0) * 255.0 / a.max(1) as f64).min(1.0)) * a as f64).round() as u8)
        .collect();
    // each frame small enough to keep a second of: its grey-backed pixels
    let grey = |rgba: &[u8], recorded: bool| -> Vec<u8> {
        let px = rgba.as_chunks::<4>().0;
        px.iter()
            .flat_map(|p| {
                [0, 1, 2].map(|k| {
                    let c = if recorded { straight[p[3] as usize * 256 + p[k] as usize] } else { p[k] };
                    (c as i32 + 128 * (255 - p[3] as i32) / 255).clamp(0, 255) as u8
                })
            })
            .collect()
    };
    let mut recorded = lightair_render::media::Stream::new(video, size, fps);
    const LAGS: usize = 6;
    // (a large widget: every so many frames, the comparing being what takes the time)
    let every = ((size.0 as usize * size.1 as usize * n) / 60_000_000).max(1);
    let mut drawn: std::collections::VecDeque<Arc<[u8]>> = Default::default();
    let mut apart: Vec<Vec<(f64, f64, usize)>> = vec![Vec::new(); LAGS];
    for i in 0..n {
        let req = FrameRequest { media, values: &values, time_s: i as f64 / fps, size, preview: false };
        let Some(f) = source.frame(&req) else { return Err((1, format!("frame {i} wasn't drawn"))) };
        drawn.push_front(f);
        drawn.truncate(LAGS);
        if i % every != 0 {
            continue;
        }
        let ms = (i as f64 + 0.5) * 1000.0 / fps - began;
        if ms < 0.0 {
            continue;
        }
        let ms = ms as u64;
        let Some(v) = recorded.frame(ms).map(|v| grey(&v, true)) else { continue };
        for (lag, d) in drawn.iter().enumerate() {
            let d = grey(d, false);
            let (mut sum, mut far) = (0u64, 0u64);
            for (a, b) in d.as_chunks::<3>().0.iter().zip(v.as_chunks::<3>().0) {
                let x = (0..3).map(|k| a[k].abs_diff(b[k]) as u64).max().unwrap_or(0);
                sum += x;
                far += (x > 48) as u64;
            }
            let px = (size.0 * size.1) as f64;
            apart[lag].push((sum as f64 / px, far as f64 / px * 100.0, i));
        }
    }
    let mean = |v: &Vec<(f64, f64, usize)>| v.iter().map(|x| x.0).sum::<f64>() / v.len().max(1) as f64;
    let best = (0..LAGS).min_by(|a, b| mean(&apart[*a]).total_cmp(&mean(&apart[*b]))).unwrap_or(0);
    let v = &apart[best];
    let mut far: Vec<f64> = v.iter().map(|x| x.1).collect();
    far.sort_by(f64::total_cmp);
    let at = |q: f64| far.get(((far.len().max(1) - 1) as f64 * q) as usize).copied().unwrap_or(0.0);
    let bad: Vec<usize> = v.iter().filter(|x| x.1 > 0.5).map(|x| x.2).collect();
    if let Some(dir) = out {
        let _ = std::fs::create_dir_all(dir);
        // (each kept from the first compared: the first frames wait for `best` before them)
        let mut order: Vec<usize> = (0..v.len()).collect();
        order.sort_by(|a, b| v[*b].1.total_cmp(&v[*a].1));
        for i in order.into_iter().take(3).map(|k| v[k].2) {
            let ms = ((i as f64 + 0.5) * 1000.0 / fps - began).max(0.0) as u64;
            let a = recorded.frame(ms).map(|v| grey(&v, true));
            let req = FrameRequest { media, values: &values, time_s: (i - best) as f64 / fps, size, preview: false };
            let b = source.frame(&req).map(|f| grey(&f, false));
            for (what, rgb) in [("recorded", a), ("again", b)] {
                let Some(rgb) = rgb else { continue };
                let rgba: Vec<u8> = rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                let _ = write_png(&dir.join(format!("{}-{i:04}-{what}.png", media.name)), size, &rgba);
            }
        }
    }
    say.event(
        json!({ "event": "compare", "media": media.name, "frames": v.len(), "lag_frames": best, "mean": mean(v),
                "far_median": at(0.5), "far_p95": at(0.95), "far_max": at(1.0), "bad": bad }),
        || {
            format!(
                "{}: {} frames, {best} frames later on air; {:.3} levels apart on average; pixels far apart: {:.3} % (95 % of frames under {:.3} %, most {:.3} %); {} frames over 0.5 %: {:?}",
                media.name, v.len(), mean(v), at(0.5), at(0.95), at(1.0), bad.len(), &bad[..bad.len().min(40)]
            )
        },
    );
    Ok(0)
}

/// FNV-1a over 8-byte words.
fn hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words {
        h ^= u64::from_le_bytes(*w);
        h = h.wrapping_mul(0x100000001b3);
    }
    for &b in rest {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// `--check`: every composition the canvas uses, rendered twice (in order on two pages, then
/// backwards and scattered in a fresh page), its frames compared.
fn check(
    project: &Project,
    canvas: lightair_model::Id,
    values: &BTreeMap<String, Value>,
    say: &Say,
) -> Result<i32, (i32, String)> {
    let resolved = project.resolved(values);
    let seq = resolved.seq(canvas).ok_or((2, "no such canvas".to_string()))?;
    let used: Vec<&Media> = resolved
        .media
        .iter()
        .filter(|m| {
            m.kind == MediaKind::Composition && seq.seq.tracks.iter().any(|t| t.clips.iter().any(|c| c.media == m.id))
        })
        .collect();
    if used.is_empty() {
        return Err((2, "nothing to check: no composition on this canvas".into()));
    }
    let mut differs = false;
    for m in used {
        let info = m.composition.clone().unwrap_or_default();
        // (a recorded widget the compositor drew has no page: drawn from its data in any order)
        let widget = lightair_widgets::take::Recorded::read(&m.path);
        if widget.as_ref().is_some_and(|w| w.drawn == lightair_widgets::take::Drawn::Native) {
            say.event(json!({ "event": "check", "media": m.name, "path": m.path, "identical": true }), || {
                format!("{}: drawn from its data", m.name)
            });
            continue;
        }
        let recorded = widget.is_some();
        let css = widget.map_or((m.width.max(2), m.height.max(2)), |w| w.view());
        let mut spec = crate::Spec::new(m.path.clone(), css);
        spec.index = info.index.clone();
        spec.fps = info.fps;
        spec.values = lightair_render::variables::values_of(&info.variables, &resolved.values);
        let size = (m.width.max(2), m.height.max(2));
        let n =
            ((m.duration_ms as f64 / 1000.0) * info.fps.0 as f64 / info.fps.1.max(1) as f64).round().max(1.0) as usize;
        let times: Vec<f64> = (0..n).map(|i| i as f64 * info.fps.1.max(1) as f64 / info.fps.0.max(1) as f64).collect();
        // (a recorded widget's page is loaded again for every step back: frames spread over it)
        let every = if recorded { n.div_ceil(120) } else { 1 };
        let times: Vec<f64> = times.into_iter().step_by(every).collect();
        let n = times.len();
        let a = crate::Renderer::open(&spec, size, 2).map_err(|e| (1, e.to_string()))?;
        let mut first: Vec<Option<Signature>> = vec![None; n];
        // (a recorded widget's are kept whole, packed, to say how far apart two pixels are)
        let mut whole: Vec<Vec<u8>> = vec![Vec::new(); n];
        a.frames(&times, |i, f| {
            if let Ok(f) = f {
                first[i] = Some(signature(&f));
                if recorded {
                    whole[i] = fdeflate::compress_to_vec(&f.rgba);
                }
            }
            true
        });
        drop(a);
        let b = crate::Renderer::open(&spec, size, 1).map_err(|e| (1, e.to_string()))?;
        let mut order: Vec<usize> = (0..n).rev().collect();
        order.extend((0..n).map(|i| (i * 37) % n));
        let mut furthest = 0u8;
        let mut seen = vec![false; n];
        // (time, box, noise)
        let mut bad: Vec<(f64, Option<PixelBox>, bool)> = Vec::new();
        for i in order {
            let frame = b.frame(times[i]).ok();
            let again = frame.as_ref().map(signature);
            if seen[i] {
                continue;
            }
            match (&first[i], &again) {
                (Some(x), Some(y)) if x.hash == y.hash => {}
                (Some(x), Some(y)) => {
                    seen[i] = true;
                    let (bx, mut noise) = compare(x, y);
                    if let (true, Some(f)) = (recorded, &frame) {
                        let was = fdeflate::decompress_to_vec(&whole[i]).unwrap_or_default();
                        let far = was.iter().zip(f.rgba.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(255);
                        furthest = furthest.max(far);
                        noise = far <= 12;
                    }
                    bad.push((times[i], bx, noise));
                }
                _ => {
                    seen[i] = true;
                    bad.push((times[i], None, false));
                }
            }
        }
        bad.sort_by(|x, y| x.0.total_cmp(&y.0));
        let real = bad.iter().filter(|(_, _, noise)| !noise).count();
        differs |= real > 0;
        // the element that probably moved: the topmost timed one shown where the first frame
        // that differs does, at its time
        let moved = bad
            .iter()
            .find(|(_, _, noise)| !noise)
            .or(bad.first())
            .and_then(|(t, bx, _)| bx.and_then(|bx| b.which(*t, bx).ok()))
            .filter(|v| !v.is_null());
        let moved_line = moved.as_ref().and_then(|v| {
            let el = v.get("element")?.as_str()?;
            Some(match v.get("inside").and_then(|i| i.as_str()) {
                Some(inside) => format!("; probably {el} (at {inside})"),
                None => format!("; probably {el}"),
            })
        });
        say.event(
            json!({ "event": "check", "media": m.name, "path": m.path, "frames": n, "identical": bad.is_empty(),
                    "same_within_noise": real == 0, "furthest_levels": furthest, "moved": moved,
                    "differing": bad.iter().map(|(t, b, noise)| json!({ "time_s": t, "box": b, "noise": noise })).collect::<Vec<_>>() }),
            || match bad.iter().find(|(_, _, noise)| !noise).or(bad.first()) {
                None => format!("{}: {n} frames, identical in any order", m.name),
                Some(_) if real == 0 && recorded => format!(
                    "{}: {n} frames, the same in any order but for rasterising noise in {} (no pixel more than {furthest} levels of 255 apart)",
                    m.name,
                    bad.len()
                ),
                Some(_) if real == 0 => format!(
                    "{}: {n} frames, the same in any order but for rasterising noise in {} (a few edge pixels, a few levels)",
                    m.name,
                    bad.len()
                ),
                Some((t, b, _)) => format!(
                    "{}: {real} of {n} frames differ; the first at {t:.3} s{}{}",
                    m.name,
                    b.map(|(x0, y0, x1, y1)| format!(", around pixels {x0},{y0} to {x1},{y1}")).unwrap_or_default(),
                    moved_line.clone().unwrap_or_default()
                ),
            },
        );
    }
    Ok(if differs { 4 } else { 0 })
}

/// A frame in brief: its hash, and each 32-pixel tile's hash and the sum of its bytes.
#[derive(Clone)]
struct Signature {
    hash: u64,
    columns: u32,
    tiles: Vec<(u64, u64)>,
}

const TILE: u32 = 32;

fn signature(f: &crate::Frame) -> Signature {
    let (w, h) = f.size;
    let columns = w.div_ceil(TILE);
    let rows = h.div_ceil(TILE);
    let mut tiles = vec![(0xcbf29ce484222325u64, 0u64); (columns * rows) as usize];
    for y in 0..h {
        let row = &f.rgba[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
        for (tx, chunk) in row.chunks(TILE as usize * 4).enumerate() {
            let t = &mut tiles[((y / TILE) * columns) as usize + tx];
            for &b in chunk {
                t.0 = (t.0 ^ b as u64).wrapping_mul(0x100000001b3);
                t.1 += b as u64;
            }
        }
    }
    Signature { hash: hash(&f.rgba), columns, tiles }
}

/// Where two frames differ (the box of the tiles that differ) and whether it's only noise: a few
/// tiles whose bytes add up to nearly the same.
fn compare(a: &Signature, b: &Signature) -> (Option<PixelBox>, bool) {
    let mut found: Option<PixelBox> = None;
    let mut tiles = 0;
    let mut noise = true;
    for (i, (x, y)) in a.tiles.iter().zip(&b.tiles).enumerate() {
        if x.0 == y.0 {
            continue;
        }
        tiles += 1;
        noise &= x.1.abs_diff(y.1) <= 64;
        let (tx, ty) = (i as u32 % a.columns * TILE, i as u32 / a.columns * TILE);
        found = Some(match found {
            None => (tx, ty, tx + TILE - 1, ty + TILE - 1),
            Some((x0, y0, x1, y1)) => (x0.min(tx), y0.min(ty), x1.max(tx + TILE - 1), y1.max(ty + TILE - 1)),
        });
    }
    (found, noise && tiles <= 32)
}

/// Left, top, right, bottom.
type PixelBox = (u32, u32, u32, u32);
