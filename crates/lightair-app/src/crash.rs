//! What Lightair keeps on this computer when something goes wrong: a log file per launch, a crash
//! log when a thread panics, and a marker that says whether the last launch ended cleanly. None
//! of it is ever sent anywhere; people attach the files to a bug report themselves.
//!
//! The folder: `~/Library/Logs/Lightair` on macOS, `%LOCALAPPDATA%\Lightair\Logs` on Windows.
//! Each launch writes `lightair-<date>-<time>.log` (the newest ten are kept), a panic writes
//! `crash-<date>-<time>.log` beside it, a native crash `crash-<date>-<time>.dmp` (a minidump,
//! native_crash.rs) with its crash log, and `running-<pid>` exists while that copy runs;
//! `unclean-launches` counts the launches in a row that didn't end cleanly (safe_mode.rs).

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

/// How many launch logs, and how many crash logs, are kept.
const KEEP: usize = 10;

/// This launch's log file.
struct Log {
    path: PathBuf,
    file: Mutex<File>,
}

static LOG: OnceLock<Log> = OnceLock::new();
/// The first crash log this launch wrote.
static CRASHED: OnceLock<PathBuf> = OnceLock::new();
/// What the last launch left: shown in the main window until dismissed.
static LAST_TIME: OnceLock<LastTime> = OnceLock::new();
static DISMISSED: AtomicBool = AtomicBool::new(false);
/// The engine's stop has been drawn (the window redraws once for it).
static ENGINE_SEEN: AtomicBool = AtomicBool::new(false);

/// The last launch ended without quitting (a crash, or it was killed).
struct LastTime {
    /// The file Show log selects: that launch's crash log, or its log.
    show: Option<PathBuf>,
    /// When it ended (its crash log's time, or its log's last write).
    ended: Option<std::time::SystemTime>,
    /// What its native crash happened in, when the crash log names a plugin or driver.
    suspect: Option<crate::native_crash::Suspect>,
    /// Launches in a row, this last one included, that didn't end cleanly.
    streak: u32,
}

/// How the last launch ended, when it didn't end cleanly (safe mode's question).
pub struct LastLaunch {
    pub ended: Option<std::time::SystemTime>,
    pub suspect: Option<crate::native_crash::Suspect>,
    pub streak: u32,
}

/// The last launch, if it didn't end cleanly (None for a copy started by a test).
pub fn last_launch() -> Option<LastLaunch> {
    LAST_TIME.get().map(|l| LastLaunch { ended: l.ended, suspect: l.suspect.clone(), streak: l.streak })
}

/// Where the logs are kept.
pub fn logs_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Logs/Lightair");
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Lightair").join("Logs");
    }
    lightair_platform::paths::data_dir().join("Logs")
}

/// Starts logging (stdout and this launch's file, filtered by `LIGHTAIR_LOG`, `info` by
/// default), notes how the last launch ended, marks this one running and installs the panic hook.
/// `watch` is false for a copy a test or screenshot hook started: it logs, but leaves the
/// running markers and the last launch's note to the copy people use.
pub fn start(watch: bool) {
    use tracing_subscriber::prelude::*;
    let dir = logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stamp = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
    let logs = listed(&dir, "lightair-", ".log");
    if watch {
        // the last launch: the newest log before this one's
        let previous = logs.last().map(|(t, _)| t.clone());
        let crashes = listed(&dir, "crash-", ".log");
        let crash = crashes.iter().rev().find(|(t, _)| previous.as_ref().is_some_and(|p| t >= p)).map(|(_, p)| p);
        // only a launch that didn't quit cleanly is told about: a panic Lightair caught and
        // carried on from (a puppet that failed to load) leaves its crash log, and no note
        let streak_file = dir.join("unclean-launches");
        let streak = if left_running(&dir) {
            let streak = std::fs::read_to_string(&streak_file).ok().and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0) + 1;
            let show = crash.cloned().or_else(|| logs.last().map(|(_, p)| p.clone()));
            let ended = show.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
            let suspect = crash.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|text| {
                text.lines().find_map(|l| l.strip_prefix(crate::native_crash::SUSPECT)).and_then(crate::native_crash::Suspect::parse)
            });
            let _ = LAST_TIME.set(LastTime { show, ended, suspect, streak });
            streak
        } else {
            0
        };
        let _ = std::fs::write(&streak_file, streak.to_string());
        let _ = std::fs::write(running_marker(&dir), b"");
    }
    let path = dir.join(format!("lightair-{stamp}.log"));
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let opened = file.is_ok();
    if let Ok(file) = file {
        let _ = LOG.set(Log { path, file: Mutex::new(file) });
    }
    prune(&dir, "lightair-");
    prune(&dir, "crash-");
    prune_files(&dir, "crash-", ".dmp");

    let filter = tracing_subscriber::EnvFilter::new(std::env::var("LIGHTAIR_LOG").unwrap_or_else(|_| "info".into()));
    let to_file = opened.then(|| tracing_subscriber::fmt::layer().with_ansi(false).with_writer(|| ToFile));
    tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer()).with(to_file).init();
    if !opened {
        tracing::warn!(dir = %dir.display(), "the log file couldn't be made: logging to the console only");
    }
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        "Lightair started"
    );

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_crash(info);
        previous(info);
    }));
    // native crashes: a minidump and a crash log, written by a watcher process
    crate::native_crash::start(&dir, log_path().as_deref());
    #[cfg(target_os = "macos")]
    no_window_restoration();
}

/// macOS: no system alert offering to reopen the windows after a crash (Lightair lays out its
/// own windows; its question after a crash is safe mode's). Before the app starts.
#[cfg(target_os = "macos")]
fn no_window_restoration() {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: NSUserDefaults' shared instance, and a key it takes a BOOL for
    unsafe {
        let defaults: *mut AnyObject = msg_send![class!(NSUserDefaults), standardUserDefaults];
        if !defaults.is_null() {
            let key = objc2_foundation::NSString::from_str("ApplePersistenceIgnoreState");
            let _: () = msg_send![defaults, setBool: true, forKey: &*key];
        }
    }
}

/// The app is quitting as it should: the next launch has nothing to say about this one.
pub fn quit_cleanly() {
    let _ = std::fs::remove_file(running_marker(&logs_dir()));
}

/// This launch's log file (if one could be made).
pub fn log_path() -> Option<PathBuf> {
    LOG.get().map(|l| l.path.clone())
}

/// Shows the logs in Finder (Explorer): this launch's log selected, or the folder. The crash logs
/// and minidumps are in the same folder.
pub fn reveal_logs() {
    reveal(log_path().unwrap_or_else(logs_dir));
}

/// Shows `path` selected in Finder (Explorer), off the UI thread.
fn reveal(path: PathBuf) {
    std::thread::spawn(move || {
        if let Err(e) = lightair_platform::files::reveal(&path) {
            tracing::warn!(%e, path = %path.display(), "couldn't show the log");
        }
    });
}

/// The note the main window shows, if any.
pub struct Note {
    pub text: &'static str,
    /// Dismiss hides it (the engine's stop stays until Lightair restarts).
    pub dismissable: bool,
}

/// What the main window says about something gone wrong: the engine stopped (this launch), or
/// the last launch didn't end well.
pub fn note() -> Option<Note> {
    if lightair_host::engine::stopped() {
        return Some(Note { text: "The engine stopped. Restart Lightair.", dismissable: false });
    }
    if DISMISSED.load(Ordering::Relaxed) {
        return None;
    }
    LAST_TIME.get()?;
    Some(Note { text: "Lightair quit unexpectedly last time.", dismissable: true })
}

/// Show log on the note: the crash log it's about, or the log.
pub fn reveal_note_log() {
    let path = if lightair_host::engine::stopped() {
        CRASHED.get().cloned().or_else(log_path)
    } else {
        LAST_TIME.get().and_then(|l| l.show.clone())
    };
    match path {
        Some(p) if p.exists() => reveal(p),
        _ => reveal_logs(),
    }
}

/// Dismiss on the note.
pub fn dismiss() {
    DISMISSED.store(true, Ordering::Relaxed);
}

/// True once, the first time the engine is found stopped (the window then redraws for the note).
pub fn engine_stop_news() -> bool {
    lightair_host::engine::stopped() && !ENGINE_SEEN.swap(true, Ordering::Relaxed)
}

/// The engine didn't start: said in a system dialog (with the error and where the log is), then
/// Lightair exits with a failure code.
pub fn engine_failed(error: &dyn std::fmt::Display) -> ! {
    tracing::error!(%error, "the engine couldn't start");
    // already said: the next launch needn't say it again
    quit_cleanly();
    let title = "Lightair couldn't start";
    let place = log_path().unwrap_or_else(logs_dir);
    let message = format!("Its engine didn't start: {error}\n\nThe log is at {}", place.display());
    if ask_show_log(title, &message) {
        // waited for: the process ends next
        let _ = lightair_platform::files::reveal(&place);
    }
    std::process::exit(1);
}

/// A system alert with Show Log and Quit; true for Show Log.
#[cfg(target_os = "macos")]
fn ask_show_log(title: &str, message: &str) -> bool {
    let script = [
        "on run argv",
        "set r to display alert (item 1 of argv) message (item 2 of argv) as critical buttons {\"Show Log\", \"Quit\"} default button \"Quit\"",
        "return button returned of r",
        "end run",
    ];
    let mut cmd = std::process::Command::new("/usr/bin/osascript");
    for line in script {
        cmd.arg("-e").arg(line);
    }
    cmd.arg(title).arg(message);
    cmd.output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "Show Log")
}

/// A system message box asking whether to show the log; true for Yes.
#[cfg(windows)]
fn ask_show_log(title: &str, message: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONERROR, MB_SETFOREGROUND, MB_YESNO, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let text = wide(&format!("{message}\n\nShow the log?"));
    let caption = wide(title);
    // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call; no owner window
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_YESNO | MB_ICONERROR | MB_SETFOREGROUND)
            == IDYES
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn ask_show_log(title: &str, message: &str) -> bool {
    eprintln!("{title}: {message}");
    false
}

/// The tracing layer's writer: this launch's log file, a line at a time.
struct ToFile;

impl std::io::Write for ToFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match LOG.get() {
            Some(log) => log.file.lock().write(buf),
            None => Ok(buf.len()),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match LOG.get() {
            Some(log) => log.file.lock().write_all(buf),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The panic hook's part: `crash-<date>-<time>.log` with what panicked, where, on which thread,
/// the backtrace, and this build and computer; a line in the log points to it. Takes no lock it
/// could already hold (the log file only if it's free).
fn write_crash(info: &std::panic::PanicHookInfo) {
    let dir = logs_dir();
    let now = chrono::Local::now();
    let stamp = now.format("%Y-%m-%d-%H%M%S");
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("unnamed");
    let message = info
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let location = info.location().map_or_else(|| "unknown".to_string(), |l| l.to_string());
    let mut text = String::new();
    let _ = writeln!(text, "Lightair {} crash log", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "Time: {}", now.format("%Y-%m-%d %H:%M:%S %:z"));
    let _ = writeln!(text, "System: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(text, "Thread: {thread}");
    let _ = writeln!(text, "Panic: {message}");
    let _ = writeln!(text, "At: {location}");
    let _ = writeln!(text, "Log: {}", LOG.get().map_or_else(|| "none".to_string(), |l| l.path.display().to_string()));
    let _ = writeln!(text, "\nBacktrace:\n{}", std::backtrace::Backtrace::force_capture());
    #[cfg(target_os = "macos")]
    text.push_str(&frames_for_symbolication());

    let _ = std::fs::create_dir_all(&dir);
    // a second panic in the same second gets a file of its own
    let written = (1..=9).find_map(|n| {
        let name = if n == 1 { format!("crash-{stamp}.log") } else { format!("crash-{stamp}-{n}.log") };
        let path = dir.join(name);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).ok()?;
        let _ = file.write_all(text.as_bytes());
        Some(path)
    });
    if let Some(path) = &written {
        let _ = CRASHED.set(path.clone());
    }
    if let Some(log) = LOG.get()
        && let Some(mut file) = log.file.try_lock()
    {
        let crash = written.as_ref().map_or_else(|| "not written".to_string(), |p| p.display().to_string());
        let _ = writeln!(file, "PANIC on thread {thread} at {location}: {message} (crash log: {crash})");
    }
}

/// macOS: the shipped program has no symbol names (they're in `Lightair.dSYM`, kept beside the
/// disk image of the release), so the names above can be empty. This is what turns the
/// addresses into names later: the program's UUID (to pick its dSYM), where it was loaded and
/// the address of every frame; then
/// `atos -arch arm64 -o Lightair.dSYM/Contents/Resources/DWARF/lightair -l <load address> <frames>`.
#[cfg(target_os = "macos")]
fn frames_for_symbolication() -> String {
    unsafe extern "C" {
        fn _dyld_get_image_header(index: u32) -> *const libc::c_void;
        fn _dyld_get_image_vmaddr_slide(index: u32) -> isize;
        fn backtrace(buffer: *mut *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    }
    let mut out = String::from("\nFor symbolication (see Lightair.dSYM):\n");
    // the main program is image 0; its load commands hold the UUID (LC_UUID, 0x1b)
    let header = unsafe { _dyld_get_image_header(0) } as *const u8;
    let slide = unsafe { _dyld_get_image_vmaddr_slide(0) };
    if !header.is_null() {
        // mach_header_64: 32 bytes, then ncmds load commands (cmd, cmdsize, ...)
        let ncmds = unsafe { *(header.add(16) as *const u32) };
        let mut at = unsafe { header.add(32) };
        for _ in 0..ncmds.min(512) {
            let (cmd, size) = unsafe { (*(at as *const u32), *(at.add(4) as *const u32)) };
            if cmd == 0x1b {
                let uuid = unsafe { std::slice::from_raw_parts(at.add(8), 16) };
                let hex: Vec<String> = uuid.iter().map(|b| format!("{b:02X}")).collect();
                let _ = writeln!(out, "UUID: {}", hex.join(""));
            }
            if size < 8 {
                break;
            }
            at = unsafe { at.add(size as usize) };
        }
    }
    // the program is linked at 0x100000000; ASLR adds the slide
    let _ = writeln!(out, "Load address: 0x{:x}", 0x1_0000_0000isize.wrapping_add(slide));
    let mut frames = [std::ptr::null_mut::<libc::c_void>(); 128];
    let n = unsafe { backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int) }.max(0) as usize;
    let list: Vec<String> = frames[..n].iter().map(|f| format!("0x{:x}", *f as usize)).collect();
    let _ = writeln!(out, "Frames: {}", list.join(" "));
    out
}

/// `prefix<stamp><suffix>` files in `dir`, oldest first, as (stamp, path).
fn listed(dir: &Path, prefix: &str, suffix: &str) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let stamp = name.strip_prefix(prefix)?.strip_suffix(suffix)?.to_string();
            Some((stamp, e.path()))
        })
        .collect();
    found.sort();
    found
}

/// Deletes all but the newest [`KEEP`] `prefix…` logs.
fn prune(dir: &Path, prefix: &str) {
    prune_files(dir, prefix, ".log");
}

/// Deletes all but the newest [`KEEP`] `prefix…suffix` files.
fn prune_files(dir: &Path, prefix: &str, suffix: &str) {
    let found = listed(dir, prefix, suffix);
    for (_, path) in found.iter().take(found.len().saturating_sub(KEEP)) {
        let _ = std::fs::remove_file(path);
    }
}

/// This copy's running marker.
fn running_marker(dir: &Path) -> PathBuf {
    dir.join(format!("running-{}", std::process::id()))
}

/// Whether a launch before this one left its running marker (it never quit): each such marker is
/// cleared. A marker whose copy is still running is left alone (macOS: a second copy started
/// from a build; Windows doesn't check and counts it too).
fn left_running(dir: &Path) -> bool {
    let mut found = false;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("running-").and_then(|p| p.parse::<u32>().ok()) else { continue };
        if pid == std::process::id() || still_running(pid) {
            continue;
        }
        found = true;
        let _ = std::fs::remove_file(entry.path());
    }
    found
}

#[cfg(unix)]
fn still_running(pid: u32) -> bool {
    // signal 0: only whether the process exists (and may be signalled)
    i32::try_from(pid).is_ok_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
}

#[cfg(not(unix))]
fn still_running(_: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    /// An empty folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lightair-crash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn pruning_keeps_the_newest_ten_logs_of_a_kind() {
        let dir = folder("prune");
        for day in 1..=12 {
            std::fs::write(dir.join(format!("lightair-2026-12-{day:02}-120000.log")), b"").unwrap();
        }
        std::fs::write(dir.join("crash-2026-12-01-120000.log"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        super::prune(&dir, "lightair-");
        let left = names(&dir);
        let launches: Vec<&String> = left.iter().filter(|n| n.starts_with("lightair-")).collect();
        assert_eq!(launches.len(), 10, "{left:?}");
        assert!(!left.contains(&"lightair-2026-12-01-120000.log".to_string()), "the oldest stays: {left:?}");
        assert!(!left.contains(&"lightair-2026-12-02-120000.log".to_string()), "the second oldest stays: {left:?}");
        assert!(left.contains(&"lightair-2026-12-12-120000.log".to_string()), "the newest went: {left:?}");
        assert!(left.contains(&"crash-2026-12-01-120000.log".to_string()), "a crash log went: {left:?}");
        assert!(left.contains(&"notes.txt".to_string()), "another file went: {left:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_marker_left_by_a_process_that_ended_means_it_quit_unexpectedly() {
        let dir = folder("ended");
        let mut child = std::process::Command::new("/bin/sh").arg("-c").arg("exit 0").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        std::fs::write(dir.join(format!("running-{pid}")), b"").unwrap();
        assert!(super::left_running(&dir), "{:?}", names(&dir));
        assert!(names(&dir).is_empty(), "the marker stays, so the next launch says it again: {:?}", names(&dir));
        assert!(!super::left_running(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_clean_quit_or_a_copy_still_running_isnt_a_crash() {
        let dir = folder("running");
        // quit cleanly: its marker removed, nothing left
        assert!(!super::left_running(&dir));
        // this copy, and another copy that's still running (the test runner's parent)
        let ours = format!("running-{}", std::process::id());
        let other = format!("running-{}", std::os::unix::process::parent_id());
        std::fs::write(dir.join(&ours), b"").unwrap();
        std::fs::write(dir.join(&other), b"").unwrap();
        assert!(!super::left_running(&dir), "{:?}", names(&dir));
        let mut both = vec![ours, other];
        both.sort();
        assert_eq!(names(&dir), both, "markers of running copies are left alone");
        let _ = std::fs::remove_dir_all(dir);
    }
}
