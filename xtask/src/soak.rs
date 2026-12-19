//! `cargo xtask soak [--hours N] [--interval S] [--record] [--stream stream-check] [--build]
//! [--keep] [--app <Lightair.app>] [--media <video>]`: the soak and leak run before a release
//! (lightair-docs `lightair/docs/releasing.md`).
//!
//! A release test copy of the app (a copy of `target/release/Lightair.app`, `cargo xtask bundle
//! --release`, or `--build`) starts on a scratch workspace with the check driver, and the harness
//! builds a busy, camera-less scene in it: a looping video with its sound, a browser source that
//! animates, a text and two effects. With `--record` it records into the scratch folder; with
//! `--stream stream-check` it streams to Stream Check on this Mac (never a real platform; it
//! starts Stream Check from the sibling checkout when nothing answers on port 8890).
//!
//! Every `--interval` seconds (10) it samples the app (the process and the Chromium helpers
//! under it: resident memory, memory footprint, threads, open file descriptors, CPU, the GPU's
//! memory in use) and asks the app for its own numbers through the check driver (`soak-sample`:
//! frames, lagged and skipped frames, dropped frames, the outputs' state, the audio shortfall
//! counters). Everything goes to `target/soak/<date>/`: `samples.csv`, `report.md` and the app's
//! log. The report gives the growth per hour of memory, threads and descriptors (a leak flag
//! above a threshold), every stall (the app not answering, frames not advancing, an output not
//! running) and every crash (the process gone, or a new minidump in the logs folder).
//!
//! macOS only for now (`ps`, `footprint`, `lsof`, the bundle). Stop early with Ctrl-C: the copy
//! is then stopped by its process id by hand (`kill <pid>`, printed at start). Nothing here
//! signs in or touches a workspace of yours (the scratch workspace is `LIGHTAIR_PROJECT`, the
//! Keychain is off).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// A leak is flagged when, after warm-up, one of these grows faster than its threshold.
const LEAK_MB_PER_HOUR: f64 = 50.0;
const LEAK_FDS_PER_HOUR: f64 = 20.0;
const LEAK_THREADS_PER_HOUR: f64 = 5.0;

struct Options {
    hours: f64,
    interval: u64,
    record: bool,
    stream: bool,
    build: bool,
    keep: bool,
    app: Option<PathBuf>,
    media: Option<PathBuf>,
}

fn options(args: &[String]) -> anyhow::Result<Options> {
    let mut o = Options {
        hours: 4.0,
        interval: 10,
        record: false,
        stream: false,
        build: false,
        keep: false,
        app: None,
        media: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or_else(|| anyhow::anyhow!("{a} needs {what}"));
        match a.as_str() {
            "--hours" => o.hours = value("a number")?.parse()?,
            "--interval" => o.interval = value("seconds")?.parse()?,
            "--record" => o.record = true,
            "--stream" => {
                let to = value("`stream-check`")?;
                anyhow::ensure!(
                    to == "stream-check",
                    "--stream goes only to Stream Check (`--stream stream-check`), never a real platform"
                );
                o.stream = true;
            }
            "--build" => o.build = true,
            "--keep" => o.keep = true,
            "--app" => o.app = Some(value("a path")?.into()),
            "--media" => o.media = Some(value("a video file")?.into()),
            other => anyhow::bail!("unknown option {other}"),
        }
    }
    anyhow::ensure!(o.hours > 0.0 && o.interval >= 2, "--hours must be positive and --interval at least 2 seconds");
    Ok(o)
}

pub fn run(args: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(cfg!(target_os = "macos"), "the soak harness runs on macOS for now");
    let o = options(args)?;
    let root = crate::root();
    let release_app = root.join("target/release/Lightair.app");
    let app = o.app.clone().unwrap_or(release_app);
    if !app.exists() {
        anyhow::ensure!(
            o.build,
            "{} isn't built: `cargo xtask bundle --release` first (or give --build)",
            app.display()
        );
        let me = std::env::current_exe()?;
        crate::run(Command::new(me).current_dir(&root).args(["bundle", "--release"]))?;
    }
    let stamp = capture("date", &["+%Y%m%d-%H%M%S"]);
    let dir = root.join("target/soak").join(stamp.trim());
    std::fs::create_dir_all(&dir)?;
    // a copy, so a rebuild during a long run can't change the app under it
    let copy = dir.join("Lightair.app");
    crate::run(Command::new("ditto").arg(&app).arg(&copy))?;
    let media = match &o.media {
        Some(m) => m.clone(),
        None => make_media(&dir)?,
    };
    let page = dir.join("soak.html");
    std::fs::write(&page, PAGE)?;

    let mut stream_check = if o.stream { Some(stream_check(&root, &dir)?) } else { None };

    let logs = PathBuf::from(std::env::var("HOME")?).join("Library/Logs/Lightair");
    let started = std::time::SystemTime::now();
    let check_file = dir.join("check.txt");
    let samples_file = dir.join("app-samples.jsonl");
    std::fs::write(&check_file, "")?;
    let log_path = dir.join("app.log");
    let log = std::fs::File::create(&log_path)?;
    let mut app_proc = Command::new(copy.join("Contents/MacOS/lightair"))
        .env("LIGHTAIR_PROJECT", dir.join("test.lightair"))
        .env("LIGHTAIR_OPEN", "check-driver")
        .env("LIGHTAIR_CHECK_FILE", &check_file)
        .env("LIGHTAIR_NO_KEYCHAIN", "1")
        .env("LIGHTAIR_BACKGROUND", "1")
        .env("LIGHTAIR_STARTER", "plain")
        .env("LIGHTAIR_LOG", "info")
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let pid = app_proc.id();
    eprintln!(
        "soak: the test copy is process {pid} (stop it with `kill {pid}` if this run is interrupted); output in {}",
        dir.display()
    );

    let mut driver = Driver { file: check_file, log: log_path, sent: 0 };
    driver.wait_ready(&mut app_proc)?;
    let setup = busy_scene(&mut driver, &media, &page, &dir, &o);
    if let Err(e) = &setup {
        eprintln!("soak: setting the scene up failed: {e}");
    }

    let outcome = sample_loop(&o, pid, &mut app_proc, &mut driver, &samples_file, &dir, &logs, started);

    // stop what was started, by process id
    if outcome.as_ref().is_ok_and(|s| !s.crashed) {
        if o.stream {
            let _ = driver.send("api stream.stop {}");
        }
        if o.record {
            let _ = driver.send("api record.stop {}");
        }
        std::thread::sleep(Duration::from_secs(4));
    }
    stop(&mut app_proc);
    // Stream Check's own view of the stream, read before it stops (the stream is already ended,
    // so its report is written)
    let session = if o.stream { stream_check_summary(&root, &dir) } else { None };
    if let Some(mut sc) = stream_check.take() {
        stop(&mut sc);
    }
    let summary = outcome?;
    let report = report(&o, &summary, setup.err().map(|e| e.to_string()), session, &dir);
    std::fs::write(dir.join("report.md"), &report)?;
    println!("{report}");
    if !o.keep {
        let _ = std::fs::remove_dir_all(&copy);
    }
    anyhow::ensure!(!summary.crashed, "the app crashed during the soak (see {})", dir.join("report.md").display());
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the app, driven through the check driver

struct Driver {
    file: PathBuf,
    log: PathBuf,
    /// "CHECK done" lines expected so far.
    sent: usize,
}

impl Driver {
    fn done(&self) -> usize {
        std::fs::read_to_string(&self.log).map(|t| t.matches("CHECK done").count()).unwrap_or(0)
    }

    /// The window is up when the log says the app started and the check driver has answered
    /// a first command.
    fn wait_ready(&mut self, app: &mut Child) -> anyhow::Result<()> {
        let t0 = Instant::now();
        let mut n = 0;
        while t0.elapsed() < Duration::from_secs(120) {
            if app.try_wait()?.is_some() {
                anyhow::bail!("the test copy ended while starting (see {})", self.log.display());
            }
            std::thread::sleep(Duration::from_secs(2));
            // a harmless command, changed each time (an unchanged line is ignored)
            n += 1;
            std::fs::write(&self.file, format!("scroll {n}\n"))?;
            std::thread::sleep(Duration::from_secs(1));
            if self.done() > 0 {
                self.sent = self.done();
                return Ok(());
            }
        }
        anyhow::bail!("the check driver never answered (see {})", self.log.display())
    }

    /// One command; waits for the app to say it ran it.
    fn send(&mut self, line: &str) -> anyhow::Result<()> {
        use std::io::Write as _;
        // each line is new, so the app sees a change
        let mut f = std::fs::OpenOptions::new().append(true).open(&self.file)?;
        writeln!(f, "{line}")?;
        self.sent += 1;
        let t0 = Instant::now();
        while self.done() < self.sent {
            anyhow::ensure!(t0.elapsed() < Duration::from_secs(20), "the app didn't run `{line}` in 20 s");
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    }
}

fn busy_scene(d: &mut Driver, media: &Path, page: &Path, dir: &Path, o: &Options) -> anyhow::Result<()> {
    let j = |v: Value| v.to_string();
    d.send(&format!(
        "api object.add {}",
        j(serde_json::json!({"kind": "media", "name": "Soak loop", "settings": {"local_file": media, "looping": true}}))
    ))?;
    d.send(&format!(
        "api object.add {}",
        j(serde_json::json!({"kind": "browser", "name": "Soak page", "settings": {"url": format!("file://{}", page.display()), "width": 640, "height": 360, "fps": 30}}))
    ))?;
    d.send(&format!(
        "api object.add {}",
        j(serde_json::json!({"kind": "text", "name": "Soak text", "settings": {"text": "Soak test"}}))
    ))?;
    for kind in ["fx.vignette", "fx.grain"] {
        d.send(&format!("api effects.add {}", j(serde_json::json!({"object": "Soak loop", "kind": kind}))))?;
    }
    if o.record {
        let folder = dir.join("recordings");
        std::fs::create_dir_all(&folder)?;
        d.send(&format!("soak-record-folder {}", folder.display()))?;
        d.send("api record.start {}")?;
    }
    if o.stream {
        d.send("soak-dest rtmp://127.0.0.1:1935/live soak_key")?;
        d.send("api stream.start {}")?;
    }
    // let the sources start
    std::thread::sleep(Duration::from_secs(5));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// sampling

#[derive(Default, Clone)]
struct Row {
    t: f64,
    rss_mb: f64,
    tree_rss_mb: f64,
    footprint_mb: f64,
    threads: f64,
    fds: f64,
    cpu: f64,
    gpu_mb: f64,
    answered: bool,
    frames: f64,
    lagged: f64,
    skipped: f64,
    net_dropped: f64,
    rec_dropped: f64,
    shortfalls: f64,
    monitor_shortfalls: f64,
    stream: String,
    record: String,
}

const HEADER: &str = "t_s,rss_mb,tree_rss_mb,footprint_mb,threads,fds,cpu_pct,gpu_mb,app_answered,total_frames,lagged_frames,encoder_skipped,net_dropped,record_dropped,audio_shortfalls,monitor_shortfalls,stream_active,record_state";

impl Row {
    fn csv(&self) -> String {
        format!(
            "{:.0},{:.1},{:.1},{:.1},{:.0},{:.0},{:.1},{:.1},{},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{},{}",
            self.t,
            self.rss_mb,
            self.tree_rss_mb,
            self.footprint_mb,
            self.threads,
            self.fds,
            self.cpu,
            self.gpu_mb,
            self.answered as u8,
            self.frames,
            self.lagged,
            self.skipped,
            self.net_dropped,
            self.rec_dropped,
            self.shortfalls,
            self.monitor_shortfalls,
            self.stream,
            self.record
        )
    }
}

#[derive(Default)]
struct Summary {
    rows: Vec<Row>,
    crashed: bool,
    crash_notes: Vec<String>,
    stalls: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn sample_loop(
    o: &Options,
    pid: u32,
    app: &mut Child,
    d: &mut Driver,
    samples: &Path,
    dir: &Path,
    logs: &Path,
    started: std::time::SystemTime,
) -> anyhow::Result<Summary> {
    let mut csv = String::from(HEADER);
    csv.push('\n');
    let mut s = Summary::default();
    let total = Duration::from_secs_f64(o.hours * 3600.0);
    let t0 = Instant::now();
    let mut last_cpu: Option<(Instant, f64)> = None;
    let mut unanswered = 0;
    while t0.elapsed() < total {
        std::thread::sleep(Duration::from_secs(o.interval));
        if let Some(status) = app.try_wait()? {
            s.crashed = true;
            s.crash_notes.push(format!("the app's process ended at {:.0} s ({status})", t0.elapsed().as_secs_f64()));
            break;
        }
        let mut row = Row { t: t0.elapsed().as_secs_f64(), ..Row::default() };
        process_numbers(pid, &mut row, &mut last_cpu);
        // the app's own numbers: one JSON line appended through the check driver
        let before = std::fs::read_to_string(samples).map(|t| t.lines().count()).unwrap_or(0);
        let _ = std::fs::OpenOptions::new().append(true).open(&d.file).and_then(|mut f| {
            use std::io::Write as _;
            writeln!(f, "soak-sample {}", samples.display())
        });
        d.sent += 1;
        let asked = Instant::now();
        while asked.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(250));
            if std::fs::read_to_string(samples).map(|t| t.lines().count()).unwrap_or(0) > before {
                break;
            }
        }
        let text = std::fs::read_to_string(samples).unwrap_or_default();
        let line = text.lines().nth(before).and_then(|l| serde_json::from_str::<Value>(l).ok());
        match line {
            Some(v) => {
                row.answered = true;
                unanswered = 0;
                let n = |p: &str| v.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
                row.frames = n("/stats/total_frames");
                row.lagged = n("/stats/lagged_frames");
                row.skipped = n("/stats/output_skipped_frames");
                row.net_dropped = n("/stats/output_dropped_network");
                row.rec_dropped = n("/stats/record_dropped_frames");
                row.shortfalls = n("/shortfalls");
                row.monitor_shortfalls = n("/monitor_shortfalls");
                row.stream = v["stream"].as_bool().map(|b| b.to_string()).unwrap_or_default();
                row.record = v["record"].as_str().unwrap_or("").to_string();
            }
            None => {
                unanswered += 1;
                s.stalls.push(format!(
                    "{:.0} s: the app didn't answer within 10 s (the main thread is stuck or busy)",
                    row.t
                ));
                // the checks below compare with the last answered row
                if let Some(p) = s.rows.iter().rev().find(|r| r.answered) {
                    row.frames = p.frames;
                    row.lagged = p.lagged;
                    row.skipped = p.skipped;
                    row.net_dropped = p.net_dropped;
                    row.rec_dropped = p.rec_dropped;
                    row.shortfalls = p.shortfalls;
                    row.monitor_shortfalls = p.monitor_shortfalls;
                }
            }
        }
        if row.answered {
            if let Some(p) = s.rows.iter().rev().find(|r| r.answered)
                && row.frames <= p.frames
            {
                s.stalls.push(format!(
                    "{:.0} s: no new frames in {:.0} s (total {:.0})",
                    row.t,
                    row.t - p.t,
                    row.frames
                ));
            }
            if o.stream && row.stream != "true" {
                s.stalls.push(format!("{:.0} s: the stream isn't running", row.t));
            }
            if o.record && row.record != "active" {
                s.stalls.push(format!("{:.0} s: the recording is `{}`, not active", row.t, row.record));
            }
        }
        csv.push_str(&row.csv());
        csv.push('\n');
        let _ = std::fs::write(dir.join("samples.csv"), &csv);
        eprintln!(
            "soak {:>6.0} s  rss {:>7.1} MB  footprint {:>7.1} MB  threads {:>3.0}  fds {:>4.0}  cpu {:>5.1}%  frames {:.0}",
            row.t, row.rss_mb, row.footprint_mb, row.threads, row.fds, row.cpu, row.frames
        );
        s.rows.push(row);
        if unanswered >= 6 {
            s.stalls.push("the app stopped answering for a minute: giving up".into());
            break;
        }
    }
    // a crash leaves a minidump and a crash log in the logs folder
    for entry in std::fs::read_dir(logs).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("crash-") && entry.metadata().and_then(|m| m.modified()).is_ok_and(|m| m >= started) {
            s.crashed = true;
            s.crash_notes.push(format!("new in the logs folder: {name}"));
        }
    }
    let _ = std::fs::write(dir.join("samples.csv"), &csv);
    Ok(s)
}

/// The process and its children (Chromium's helpers): memory, threads, descriptors, CPU, GPU.
fn process_numbers(pid: u32, row: &mut Row, last_cpu: &mut Option<(Instant, f64)>) {
    let all = capture("ps", &["-A", "-o", "pid=,ppid=,rss=,time="]);
    let mut procs: Vec<(u32, u32, f64, f64)> = vec![];
    for l in all.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() >= 4 {
            procs.push((
                f[0].parse().unwrap_or(0),
                f[1].parse().unwrap_or(0),
                f[2].parse().unwrap_or(0.0),
                cpu_seconds(f[3]),
            ));
        }
    }
    let mut tree = vec![pid];
    let mut i = 0;
    while i < tree.len() {
        let p = tree[i];
        let kids: Vec<u32> = procs.iter().filter(|x| x.1 == p && !tree.contains(&x.0)).map(|x| x.0).collect();
        tree.extend(kids);
        i += 1;
    }
    if let Some(me) = procs.iter().find(|p| p.0 == pid) {
        row.rss_mb = me.2 / 1024.0;
        let cpu = me.3;
        let now = Instant::now();
        if let Some((t, c)) = last_cpu.replace((now, cpu)) {
            let wall = now.duration_since(t).as_secs_f64();
            if wall > 0.5 {
                row.cpu = (cpu - c) / wall * 100.0;
            }
        }
    }
    row.tree_rss_mb = procs.iter().filter(|p| tree.contains(&p.0)).map(|p| p.2).sum::<f64>() / 1024.0;
    row.footprint_mb = footprint_mb(pid);
    let threads = capture("ps", &["-M", "-p", &pid.to_string()]).lines().count();
    row.threads = threads.saturating_sub(1) as f64;
    row.fds = capture("lsof", &["-n", "-P", "-p", &pid.to_string()]).lines().count().saturating_sub(1) as f64;
    row.gpu_mb = gpu_in_use_mb();
}

fn cpu_seconds(t: &str) -> f64 {
    let (days, t) = t.split_once('-').map_or((0.0, t), |(d, t)| (d.parse().unwrap_or(0.0), t));
    days * 86400.0 + t.split(':').fold(0.0, |s, p| s * 60.0 + p.parse::<f64>().unwrap_or(0.0))
}

/// `footprint -p <pid>`: "Footprint: 1234 MB" (or KB, GB) on its total line.
fn footprint_mb(pid: u32) -> f64 {
    let out = capture("footprint", &["-p", &pid.to_string(), "--noCategories"]);
    for l in out.lines() {
        // "zsh [123]: 64-bit    Footprint: 2016 KB (16384 bytes per page)"
        if let Some((_, rest)) = l.split_once("Footprint: ") {
            let mut w = rest.split_whitespace();
            let n: f64 = w.next().and_then(|n| n.replace(',', "").parse().ok()).unwrap_or(0.0);
            return match w.next().unwrap_or("MB") {
                "KB" => n / 1024.0,
                "GB" => n * 1024.0,
                _ => n,
            };
        }
    }
    0.0
}

/// The GPU's system memory in use (all processes: IOAccelerator's statistics), MB.
fn gpu_in_use_mb() -> f64 {
    let out = capture("ioreg", &["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"]);
    out.split("\"In use system memory\"=")
        .nth(1)
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()?.parse::<f64>().ok())
        .map_or(0.0, |b| b / (1 << 20) as f64)
}

// ---------------------------------------------------------------------------------------------
// the report

/// Least-squares slope of `y` against `t` (seconds), per hour.
fn slope_per_hour(rows: &[&Row], y: impl Fn(&Row) -> f64) -> f64 {
    let n = rows.len() as f64;
    if rows.len() < 3 {
        return 0.0;
    }
    let (mt, my) = (rows.iter().map(|r| r.t).sum::<f64>() / n, rows.iter().map(|r| y(r)).sum::<f64>() / n);
    let num: f64 = rows.iter().map(|r| (r.t - mt) * (y(r) - my)).sum();
    let den: f64 = rows.iter().map(|r| (r.t - mt).powi(2)).sum();
    if den == 0.0 { 0.0 } else { num / den * 3600.0 }
}

fn report(o: &Options, s: &Summary, setup_error: Option<String>, session: Option<String>, dir: &Path) -> String {
    let mut r = String::new();
    let last = s.rows.last().cloned().unwrap_or_default();
    let first = s.rows.first().cloned().unwrap_or_default();
    let _ = writeln!(r, "# Soak report\n");
    let _ = writeln!(
        r,
        "{:.2} h planned, {:.0} s sampled ({} samples every {} s). Recording: {}. Streaming to Stream Check: {}. Files: `{}`.\n",
        o.hours,
        last.t,
        s.rows.len(),
        o.interval,
        o.record,
        o.stream,
        dir.display()
    );
    if let Some(e) = setup_error {
        let _ = writeln!(r, "**The scene wasn't fully built:** {e}\n");
    }
    // growth after warm-up: the first quarter of the run (at most 10 minutes) is left out
    let warm = (last.t * 0.25).min(600.0);
    let after: Vec<&Row> = s.rows.iter().filter(|x| x.t >= warm).collect();
    let short = after.len() < 12 || last.t < 900.0;
    let _ = writeln!(
        r,
        "## Growth per hour (after {warm:.0} s of warm-up{})\n",
        if short { "; **too short a run to trust**: use 4 h or more" } else { "" }
    );
    let _ = writeln!(r, "| What | Start | End | Growth per hour | Leak threshold | |\n|---|---|---|---|---|---|");
    let mut leaks = vec![];
    let mut line = |name: &str, unit: &str, a: f64, b: f64, g: f64, limit: f64| {
        // a run that is too short to judge shows its numbers but flags nothing
        let flag = g > limit && !short && b > a;
        if flag {
            leaks.push(name.to_string());
        }
        let _ = writeln!(
            r,
            "| {name} | {a:.1} {unit} | {b:.1} {unit} | {g:+.1} {unit}/h | {limit:.0} {unit}/h | {} |",
            if flag { "**LEAK?**" } else { "ok" }
        );
    };
    line(
        "Footprint",
        "MB",
        first.footprint_mb,
        last.footprint_mb,
        slope_per_hour(&after, |x| x.footprint_mb),
        LEAK_MB_PER_HOUR,
    );
    line("Resident memory", "MB", first.rss_mb, last.rss_mb, slope_per_hour(&after, |x| x.rss_mb), LEAK_MB_PER_HOUR);
    line(
        "With Chromium's helpers",
        "MB",
        first.tree_rss_mb,
        last.tree_rss_mb,
        slope_per_hour(&after, |x| x.tree_rss_mb),
        LEAK_MB_PER_HOUR,
    );
    line("Threads", "", first.threads, last.threads, slope_per_hour(&after, |x| x.threads), LEAK_THREADS_PER_HOUR);
    line("Open descriptors", "", first.fds, last.fds, slope_per_hour(&after, |x| x.fds), LEAK_FDS_PER_HOUR);
    let _ = writeln!(
        r,
        "\nGPU memory in use (the whole Mac, for the picture): {:.0} MB at the start, {:.0} MB at the end. Peak footprint {:.0} MB.\n",
        first.gpu_mb,
        last.gpu_mb,
        s.rows.iter().map(|x| x.footprint_mb).fold(0.0, f64::max)
    );
    let _ = writeln!(r, "## Frames and audio (the whole run)\n");
    let _ = writeln!(
        r,
        "- Frames: {:.0}; lagged {:.0}; skipped by the encoder {:.0}; dropped on the network {:.0}; dropped in the recording {:.0}.\n- Audio shortfalls: {:.0} (engine), {:.0} (monitor).\n- CPU: average {:.0} %.",
        last.frames,
        last.lagged,
        last.skipped,
        last.net_dropped,
        last.rec_dropped,
        last.shortfalls,
        last.monitor_shortfalls,
        s.rows.iter().map(|x| x.cpu).sum::<f64>() / s.rows.len().max(1) as f64
    );
    let _ = writeln!(r, "\n## Stalls ({})\n", s.stalls.len());
    if s.stalls.is_empty() {
        let _ = writeln!(r, "None.");
    }
    for x in s.stalls.iter().take(30) {
        let _ = writeln!(r, "- {x}");
    }
    if s.stalls.len() > 30 {
        let _ = writeln!(r, "- … and {} more (samples.csv)", s.stalls.len() - 30);
    }
    let _ = writeln!(r, "\n## Crashes ({})\n", s.crash_notes.len());
    if s.crash_notes.is_empty() {
        let _ = writeln!(r, "None.");
    }
    for x in &s.crash_notes {
        let _ = writeln!(r, "- {x} (minidumps are in `~/Library/Logs/Lightair`, with the crash log)");
    }
    if let Some(x) = session {
        let _ = writeln!(r, "\n## Stream Check\n\n{x}");
    }
    let verdict = if s.crashed {
        "FAIL: crashed".to_string()
    } else if !leaks.is_empty() && !short {
        format!("FAIL: growth in {}", leaks.join(", "))
    } else if !s.stalls.is_empty() {
        "CHECK: stalls (read them)".to_string()
    } else if short {
        "OK so far (too short to judge leaks)".to_string()
    } else {
        "PASS".to_string()
    };
    let _ = writeln!(r, "\n## Verdict: {verdict}");
    r
}

// ---------------------------------------------------------------------------------------------
// helpers

/// A command's standard output, or "" when it can't run.
fn capture(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// SIGTERM, then SIGKILL after 15 s: only this child, by its process id.
fn stop(child: &mut Child) {
    let _ = Command::new("kill").arg(child.id().to_string()).status();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A 10 s looping clip with sound (ffmpeg's test sources), made once per run.
fn make_media(dir: &Path) -> anyhow::Result<PathBuf> {
    let out = dir.join("soak-loop.mp4");
    let made = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=30:duration=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=10",
        ])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&out)
        .status();
    anyhow::ensure!(
        made.is_ok_and(|s| s.success()),
        "ffmpeg couldn't make the test clip (install ffmpeg or give --media <video>)"
    );
    Ok(out)
}

/// Stream Check on this Mac: the one already running, or the sibling checkout's release build,
/// started here (its data in the run's folder) and stopped with the run.
fn stream_check(root: &Path, dir: &Path) -> anyhow::Result<Child> {
    let up = !capture("curl", &["-s", "-m", "2", "localhost:8890"]).is_empty();
    if up {
        // a stand-in that does nothing, so the caller has one child to stop
        return Ok(Command::new("sleep").arg("1000000").spawn()?);
    }
    let bin = root.join("../stream-check/target/release/stream-check");
    anyhow::ensure!(
        bin.exists(),
        "Stream Check isn't running and isn't built ({}): `cargo build --release` in stream-check",
        bin.display()
    );
    let child = Command::new(bin)
        .args(["serve", "--data"])
        .arg(dir.join("stream-check-data"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_secs(3));
    Ok(child)
}

/// The newest session's short text from Stream Check (`report latest --summary`).
fn stream_check_summary(root: &Path, dir: &Path) -> Option<String> {
    let bin = root.join("../stream-check/target/release/stream-check");
    let out = Command::new(bin)
        .args(["report", "latest", "--summary", "--data"])
        .arg(dir.join("stream-check-data"))
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then(|| format!("```\n{text}\n```"))
}

/// The browser source's page: moving shapes and a clock, so it draws every frame.
const PAGE: &str = r#"<!doctype html><meta charset="utf-8"><body style="margin:0;background:#102030;color:#fff;font:48px sans-serif">
<div id="t" style="position:absolute;left:20px;top:10px"></div><div id="b" style="position:absolute;width:80px;height:80px;background:#f84;border-radius:50%"></div>
<script>let x=0;(function f(){x+=4;document.getElementById('b').style.transform=`translate(${x%560}px,${150+Math.sin(x/30)*100}px)`;
document.getElementById('t').textContent=new Date().toISOString().slice(11,23);requestAnimationFrame(f)})()</script>"#;
