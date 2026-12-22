//! Exports with compositions in them run in a render process: this app's own binary started as
//! `lightair render` (lightair-compose), whose Chromium is set up to draw frame-exact
//! (`lightair_web::set_deterministic`, global to a process, so Live's pages never run that way).
//! The app's own Chromium draws the player's preview; the file is always made here.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lightair_render::exporter::ExportSettings;
use lightair_render::multicam::Multicam;
use lightair_render::sequence::{Canvas, Media, MediaKind, Project, Sequence, Variable};
use serde_json::Value;

/// How long a stopped render process has to end by itself.
const STOPS_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a canvas's export needs the render process: it has composition media and Chromium is
/// here to draw them.
pub fn needed(media: &[Media]) -> bool {
    media.iter().any(|m| m.kind == MediaKind::Composition) && lightair_web::available()
}

/// What an export is made of, as the render process reads it.
pub struct Job<'a> {
    pub name: &'a str,
    pub media: &'a [Media],
    pub seq: &'a Sequence,
    pub compounds: &'a [Canvas],
    pub multicams: &'a [Multicam],
    pub variables: &'a [Variable],
    pub values: &'a std::collections::BTreeMap<String, Value>,
}

/// Exports `job` to `out` with `settings` over `range` (ms) in a render process; `progress` gets
/// 0…1 and says whether to go on (false: the process is stopped). The file written.
pub fn export(
    job: Job<'_>,
    out: &Path,
    settings: &ExportSettings,
    range: (u64, u64),
    mut progress: impl FnMut(f32) -> bool,
) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir =
        std::env::temp_dir().join(format!("lightair-render-job-{}-{}", std::process::id(), lightair_model::Id::new()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let result = (|| {
        let mut p = Project::new(job.name, job.seq.size, job.seq.fps.round().max(1.0) as u32);
        p.media = job.media.to_vec();
        p.canvases[0].sequence = job.seq.clone();
        p.compounds = job.compounds.to_vec();
        p.multicams = job.multicams.to_vec();
        p.variables = job.variables.to_vec();
        p.values = job.values.clone();
        let project = dir.join("project.json");
        std::fs::write(&project, serde_json::to_vec(&p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let settings_file = dir.join("settings.json");
        std::fs::write(&settings_file, serde_json::to_vec(settings).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut child = std::process::Command::new(&exe)
            .arg("render")
            .arg(&project)
            .arg("-o")
            .arg(out)
            .arg("--settings")
            .arg(&settings_file)
            .arg("--range")
            .arg(format!("{}ms..{}ms", range.0, range.1))
            .arg("--json")
            .arg("--force")
            // (it stops, and clears up, when its stdin closes: when this app ends, however it does)
            .arg("--job")
            .arg(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("the render process didn't start: {e}"))?;
        let mut held = child.stdin.take();
        let stdout = child.stdout.take().ok_or("the render process has no output")?;
        let stopped = Arc::new(AtomicBool::new(false));
        let mut written: Option<PathBuf> = None;
        let mut error: Option<String> = None;
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            match v["event"].as_str() {
                Some("progress") => {
                    if !progress(v["fraction"].as_f64().unwrap_or(0.0) as f32) {
                        stopped.store(true, Ordering::Relaxed);
                        // asked to stop, so what it half made goes; ended if it doesn't
                        drop(held.take());
                        let until = std::time::Instant::now() + STOPS_WITHIN;
                        while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < until {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        let _ = child.kill();
                        break;
                    }
                }
                Some("done") => written = v["output"].as_str().map(PathBuf::from),
                Some("error") => error = v["message"].as_str().map(str::to_string),
                _ => {}
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if stopped.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        match (status.success(), written) {
            (true, Some(path)) => Ok(path),
            (true, None) => Ok(out.to_path_buf()),
            (false, _) => Err(error.unwrap_or_else(|| format!("the render process failed ({status})"))),
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}
