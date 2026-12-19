//! Native crashes: a fault in Lightair's own code, a VST3 or Audio Unit, Chromium or a graphics
//! driver, which the panic hook (crash.rs) never sees. A small watcher process (this program,
//! started again with [`WATCH_FLAG`]) waits beside Lightair; when Lightair faults, its crash
//! handler hands the watcher what it needs and waits while the watcher writes a minidump of it,
//! `crash-<date>-<time>.dmp`, and a crash log beside it, `crash-<date>-<time>.log` (the version,
//! the fault, the module it happened in, this launch's log and the minidump's name), in the logs
//! folder. Nothing is sent anywhere.
//!
//! macOS: the handler is the task's exception ports (and SIGABRT); Lightair's task port reaches the
//! watcher in a Mach message through a bootstrap name of its own (`app.lightair.crash.<pid>`), so it
//! works with the hardened runtime (sending one's own task port needs no entitlement). Windows: the
//! unhandled-exception filter (and abort, pure calls, invalid parameters); the watcher reads the
//! exception's address from a pipe and opens Lightair with `MiniDumpWriteDump`.
//!
//! The watcher blocks until it's needed (no timers, no polling) and ends when Lightair does (its
//! stdin closes). `LIGHTAIR_CRASH_DUMPS=0` leaves it out. Debug builds only: `LIGHTAIR_CRASH_TEST=fault`
//! (a null write) or `=abort`, half a second after the handler is installed, on a thread of its own,
//! to check it.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// The watcher's command-line flag: `lightair --crash-watch <logs folder> <launch log>`.
pub const WATCH_FLAG: &str = "--crash-watch";

/// How long a crashing Lightair waits for its minidump.
const WAIT: Duration = Duration::from_secs(10);

/// The way to the watcher, once it's ready.
#[cfg(target_os = "macos")]
static WATCHER: OnceLock<crash_context::ipc::Client> = OnceLock::new();

/// The watcher's stdin (requests) and stdout (its answer).
#[cfg(windows)]
static WATCHER: OnceLock<(File, File)> = OnceLock::new();

/// Starts the watcher and, once it's ready, the crash handler: on a thread of its own, so start-up
/// doesn't wait. `log` is this launch's log, named in the crash log.
pub fn start(dir: &Path, log: Option<&Path>) {
    if !cfg!(any(target_os = "macos", windows)) || std::env::var("LIGHTAIR_CRASH_DUMPS").is_ok_and(|v| v == "0") {
        return;
    }
    let dir = dir.to_path_buf();
    let log = log.map(Path::to_path_buf);
    let _ = std::thread::Builder::new().name("crash-watch".into()).spawn(move || match connect(&dir, log.as_deref()) {
        Ok(()) => {
            tracing::debug!("native crashes are caught (minidumps in the logs folder)");
            #[cfg(debug_assertions)]
            crash_test();
        }
        Err(why) => tracing::warn!(%why, "native crashes won't leave a minidump"),
    });
}

/// Starts the watcher, connects to it and installs the handler.
#[cfg(any(target_os = "macos", windows))]
fn connect(dir: &Path, log: Option<&Path>) -> Result<(), String> {
    use std::io::BufRead as _;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg(WATCH_FLAG).arg(dir).arg(log.unwrap_or(Path::new(""))).stdin(Stdio::piped()).stdout(Stdio::piped());
    #[cfg(target_os = "macos")]
    cmd.arg(bootstrap_name());
    let mut child = cmd.spawn().map_err(|e| format!("the watcher didn't start: {e}"))?;
    let stdin = child.stdin.take().ok_or("no pipe to the watcher")?;
    let stdout = child.stdout.take().ok_or("no pipe from the watcher")?;
    // it says "ready" once it can take a crash
    let mut stdout = std::io::BufReader::new(stdout);
    let mut line = String::new();
    stdout.read_line(&mut line).map_err(|e| e.to_string())?;
    if line.trim() != "ready" {
        return Err(format!("the watcher didn't start ({})", line.trim()));
    }
    // the watcher ends when this copy does: its stdin closes (never waited for: not a zombie
    // while this copy runs, and reaped by the system after)
    #[cfg(target_os = "macos")]
    {
        let name = std::ffi::CString::new(bootstrap_name()).map_err(|e| e.to_string())?;
        let client =
            crash_context::ipc::Client::create(&name).map_err(|e| format!("the watcher isn't reachable: {e}"))?;
        let _ = WATCHER.set(client);
        // kept open for as long as this copy runs
        std::mem::forget(stdin);
        std::mem::forget(stdout);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::OwnedHandle;
        let _ = WATCHER.set((File::from(OwnedHandle::from(stdin)), File::from(OwnedHandle::from(stdout.into_inner()))));
    }
    std::mem::forget(child);
    // SAFETY: the handler only sends what the watcher needs and waits for its answer; it takes no
    // lock anything else holds and allocates nothing
    let handler = crash_handler::CrashHandler::attach(unsafe { crash_handler::make_crash_event(on_crash) })
        .map_err(|e| format!("the crash handler couldn't be installed: {e}"))?;
    // installed for the rest of this copy's life
    std::mem::forget(handler);
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn connect(_: &Path, _: Option<&Path>) -> Result<(), String> {
    Err("not on this system".into())
}

/// This copy's watcher's bootstrap name.
#[cfg(target_os = "macos")]
fn bootstrap_name() -> String {
    format!("app.lightair.crash.{}", std::process::id())
}

/// The crash handler's part: hands the crash to the watcher and waits for the minidump. True when
/// it was written (the system's own crash report and ending follow either way).
#[cfg(target_os = "macos")]
fn on_crash(context: &crash_handler::CrashContext) -> crash_handler::CrashEventResult {
    let written = WATCHER.get().is_some_and(|w| {
        matches!(w.send_crash_context(context, Some(Duration::from_secs(2)), Some(WAIT)), Ok(Some(_)))
    });
    crash_handler::CrashEventResult::Handled(written)
}

#[cfg(windows)]
fn on_crash(context: &crash_handler::CrashContext) -> crash_handler::CrashEventResult {
    let Some((to, from)) = WATCHER.get() else { return crash_handler::CrashEventResult::Handled(false) };
    let mut request = [0u8; REQUEST];
    request[0..8].copy_from_slice(&(context.exception_pointers as u64).to_le_bytes());
    request[8..12].copy_from_slice(&context.process_id.to_le_bytes());
    request[12..16].copy_from_slice(&context.thread_id.to_le_bytes());
    request[16..20].copy_from_slice(&context.exception_code.to_le_bytes());
    let mut to = to;
    if to.write_all(&request).is_err() {
        return crash_handler::CrashEventResult::Handled(false);
    }
    crash_handler::CrashEventResult::Handled(wait_for_answer(from))
}

/// Windows: a request's size (the exception's address, the process and thread, the code).
#[cfg(windows)]
const REQUEST: usize = 24;

/// Windows: waits up to [`WAIT`] for the watcher's one byte (a pipe read has no timeout of its
/// own, so it's peeked at first).
#[cfg(windows)]
fn wait_for_answer(from: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let started = std::time::Instant::now();
    while started.elapsed() < WAIT {
        let mut available = 0u32;
        // SAFETY: the pipe's handle stays open (WATCHER keeps it); only the count is asked for
        let ok = unsafe {
            PeekNamedPipe(
                from.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return false;
        }
        if available > 0 {
            let mut answer = [0u8; 1];
            let mut from = from;
            return from.read_exact(&mut answer).is_ok() && answer[0] == 1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Debug builds: `LIGHTAIR_CRASH_TEST=fault` or `abort` crashes this copy half a second after the
/// handler is installed, on a thread of its own.
#[cfg(debug_assertions)]
fn crash_test() {
    let Ok(how) = std::env::var("LIGHTAIR_CRASH_TEST") else { return };
    let _ = std::thread::Builder::new().name("crash-test".into()).spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        tracing::warn!(%how, "crashing on purpose (LIGHTAIR_CRASH_TEST)");
        if how == "abort" {
            std::process::abort();
        }
        // SAFETY: none: this is the crash
        unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
    });
}

// ------------------------------------------------------------------ the watcher

/// The watcher's entry point (`lightair --crash-watch …`), before anything else starts.
pub fn watch_main() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|a| a != WATCH_FLAG) {
        return None;
    }
    let dir = PathBuf::from(args.next()?);
    let log = args.next().map(PathBuf::from).filter(|p| !p.as_os_str().is_empty());
    #[cfg(target_os = "macos")]
    let name = args.next()?.into_string().ok()?;
    #[cfg(target_os = "macos")]
    return Some(watch_mac(&dir, log.as_deref(), &name));
    #[cfg(windows)]
    return Some(watch_windows(&dir, log.as_deref()));
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (dir, log);
        Some(1)
    }
}

/// Held while a minidump is written: the watcher doesn't end in the middle of one.
#[cfg(target_os = "macos")]
static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Ends the watcher once Lightair has ended (its stdin closes), unless it's writing (Windows:
/// the watcher's one read sees the end itself).
#[cfg(target_os = "macos")]
fn end_with_lightair() {
    let _ = std::thread::Builder::new().name("crash-watch-end".into()).spawn(|| {
        let mut buf = [0u8; 64];
        let mut stdin = std::io::stdin();
        while stdin.read(&mut buf).is_ok_and(|n| n > 0) {}
        let _writing = WRITING.lock();
        std::process::exit(0);
    });
}

#[cfg(target_os = "macos")]
fn watch_mac(dir: &Path, log: Option<&Path>, name: &str) -> i32 {
    let Ok(cname) = std::ffi::CString::new(name) else { return 1 };
    let mut server = match crash_context::ipc::Server::create(&cname) {
        Ok(s) => s,
        Err(e) => {
            println!("no bootstrap name: {e}");
            return 1;
        }
    };
    println!("ready");
    let _ = std::io::stdout().flush();
    end_with_lightair();
    loop {
        // blocks (a day at a time) until a crash arrives
        match server.try_recv_crash_context(Some(Duration::from_secs(24 * 3600))) {
            Ok(Some(mut received)) => {
                let writing = WRITING.lock();
                let fault = describe_mac(received.crash_context.exception);
                let mut writer =
                    minidump_writer::minidump_writer::MinidumpWriter::with_crash_context(received.crash_context);
                record(dir, log, received.pid, &fault, |file| writer.dump(file).map_err(|e| e.to_string()));
                let _ = received.acker.send_ack(1, Some(Duration::from_secs(2)));
                drop(writing);
                return 0;
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("crash watcher: {e}");
                return 1;
            }
        }
    }
}

#[cfg(windows)]
fn watch_windows(dir: &Path, log: Option<&Path>) -> i32 {
    println!("ready");
    let _ = std::io::stdout().flush();
    let mut request = [0u8; REQUEST];
    // EOF: Lightair ended without crashing
    if std::io::stdin().read_exact(&mut request).is_err() {
        return 0;
    }
    let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap_or_default());
    let pointers = u64::from_le_bytes(request[0..8].try_into().unwrap_or_default());
    let context = crash_context::CrashContext {
        exception_pointers: pointers as usize as *const _,
        process_id: word(8),
        thread_id: word(12),
        exception_code: word(16) as i32,
    };
    let fault = describe_windows(context.exception_code);
    record(dir, log, context.process_id, &fault, |file| {
        minidump_writer::minidump_writer::MinidumpWriter::dump_crash_context(&context, None, file)
            .map_err(|e| e.to_string())?;
        use std::io::Seek as _;
        file.seek(std::io::SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        Ok(bytes)
    });
    let _ = std::io::stdout().write_all(&[1]);
    let _ = std::io::stdout().flush();
    0
}

/// Writes the minidump (`dump` fills the file and gives its bytes) and the crash log beside it,
/// and a line in the launch's log pointing to them.
fn record(
    dir: &Path,
    log: Option<&Path>,
    pid: u32,
    fault: &str,
    dump: impl FnOnce(&mut File) -> Result<Vec<u8>, String>,
) {
    let _ = std::fs::create_dir_all(dir);
    let now = chrono::Local::now();
    let stamp = now.format("%Y-%m-%d-%H%M%S");
    // a panic's crash log in the same second keeps its name
    let Some((stem, mut file)) = (1..=9).find_map(|n| {
        let stem = if n == 1 { format!("crash-{stamp}") } else { format!("crash-{stamp}-{n}") };
        if dir.join(format!("{stem}.log")).exists() {
            return None;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.join(format!("{stem}.dmp")))
            .ok()?;
        Some((stem, file))
    }) else {
        return;
    };
    let dumped = dump(&mut file);
    let _ = file.flush();
    let mut text = String::new();
    let _ = writeln!(text, "Lightair {} crash log (native)", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "Time: {}", now.format("%Y-%m-%d %H:%M:%S %:z"));
    let _ = writeln!(text, "System: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(text, "Process: {pid}");
    let _ = writeln!(text, "Fault: {fault}");
    match &dumped {
        Ok(bytes) => {
            if let Some((module, suspect)) = faulting_module(bytes) {
                let _ = writeln!(text, "In: {module}");
                if let Some(s) = suspect {
                    let _ = writeln!(text, "{SUSPECT}{}", s.line());
                }
            }
            let _ = writeln!(text, "Minidump: {stem}.dmp ({} bytes)", bytes.len());
        }
        Err(why) => {
            let _ = writeln!(text, "Minidump: not written ({why})");
            drop(file);
            let _ = std::fs::remove_file(dir.join(format!("{stem}.dmp")));
        }
    }
    let _ = writeln!(text, "Log: {}", log.map_or_else(|| "none".to_string(), |l| l.display().to_string()));
    let _ = std::fs::write(dir.join(format!("{stem}.log")), &text);
    if let Some(log) = log
        && let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(log)
    {
        let _ = writeln!(f, "NATIVE CRASH: {fault} (crash log: {})", dir.join(format!("{stem}.log")).display());
    }
}

/// The crash log's line naming the plugin or driver the crash happened in.
pub const SUSPECT: &str = "Suspect: ";

/// What a native crash happened in, when it isn't Lightair's own code or the system's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suspect {
    Vst3(String),
    AudioUnit(String),
    /// Chromium (browser sources).
    Browser,
    /// A graphics driver (its file's name).
    Driver(String),
}

impl Suspect {
    /// As written in the crash log after [`SUSPECT`].
    fn line(&self) -> String {
        match self {
            Suspect::Vst3(name) => format!("vst3 {name}"),
            Suspect::AudioUnit(name) => format!("au {name}"),
            Suspect::Browser => "browser".into(),
            Suspect::Driver(name) => format!("driver {name}"),
        }
    }

    /// Read back from a crash log's line.
    pub fn parse(line: &str) -> Option<Suspect> {
        let (kind, name) = line.split_once(' ').unwrap_or((line, ""));
        let name = name.trim().to_string();
        match kind {
            "vst3" if !name.is_empty() => Some(Suspect::Vst3(name)),
            "au" if !name.is_empty() => Some(Suspect::AudioUnit(name)),
            "browser" => Some(Suspect::Browser),
            "driver" if !name.is_empty() => Some(Suspect::Driver(name)),
            _ => None,
        }
    }

    /// The name shown, and the kind after it ("Acme Compressor", "VST3").
    pub fn shown(&self) -> (String, &'static str) {
        match self {
            Suspect::Vst3(n) => (n.clone(), "VST3"),
            Suspect::AudioUnit(n) => (n.clone(), "Audio Unit"),
            Suspect::Browser => ("Chromium".into(), "browser sources"),
            Suspect::Driver(n) => (n.clone(), "graphics driver"),
        }
    }
}

/// The module the crash happened in (its path), and the plugin or driver that is, if it's one: the
/// faulting instruction's module, or, when that's the system's (an abort, a fault inside a system
/// call), the first other module on the crashing thread's stack.
fn faulting_module(dump: &[u8]) -> Option<(String, Option<Suspect>)> {
    use minidump::{
        Minidump, MinidumpException, MinidumpMiscInfo, MinidumpModuleList, MinidumpSystemInfo, MinidumpThreadList,
        Module as _,
    };
    let md = Minidump::read(dump).ok()?;
    let exception: MinidumpException = md.get_stream().ok()?;
    let system: MinidumpSystemInfo = md.get_stream().ok()?;
    let misc: Option<MinidumpMiscInfo> = md.get_stream().ok();
    let modules: MinidumpModuleList = md.get_stream().ok()?;
    let context = exception.context(&system, misc.as_ref())?;
    let at = |address: u64| modules.module_at_address(address).map(|m| m.code_file().into_owned());
    let ip = at(context.get_instruction_pointer());
    if let Some(path) = &ip
        && !is_system(path)
    {
        return Some((path.clone(), suspect(path)));
    }
    // the first module of anyone else's on the stack
    let threads: MinidumpThreadList = md.get_stream().ok()?;
    let memory = md.get_memory()?;
    let thread = threads.get_thread(exception.get_crashing_thread_id())?;
    let stack = thread.stack_memory(&memory)?;
    let sp = context.get_stack_pointer();
    let end = stack.base_address().saturating_add(stack.size());
    let found = (sp.max(stack.base_address())..end)
        .step_by(8)
        .take(16 * 1024)
        .filter_map(|a| stack.get_memory_at_address::<u64>(a))
        .find_map(|word| at(word).filter(|p| !is_system(p)));
    match found {
        Some(path) => Some((path.clone(), suspect(&path))),
        None => ip.map(|p| (p, None)),
    }
}

/// A module of the system's (graphics drivers aside: they're named).
fn is_system(path: &str) -> bool {
    let lower = path.to_lowercase().replace('\\', "/");
    driver(&lower).is_none()
        && (lower.starts_with("/usr/lib/") || lower.starts_with("/system/") || lower.contains(":/windows/"))
}

/// A graphics driver's file name.
fn driver(lower: &str) -> Option<String> {
    let file = lower.rsplit('/').next()?.to_string();
    let mac = lower.starts_with("/system/library/extensions/")
        && ["agx", "amd", "intel", "geforce", "nvda", "gpu"].iter().any(|k| file.contains(k));
    let windows = lower.contains("/driverstore/")
        || ["nvwgf2um", "nvd3dum", "nvoglv", "amdxx", "atidxx", "atiumd", "igd10", "igd12", "igdumd", "igc64"]
            .iter()
            .any(|k| file.starts_with(k));
    (mac || windows).then_some(file)
}

/// The plugin, Chromium or driver a module path belongs to.
fn suspect(path: &str) -> Option<Suspect> {
    let lower = path.to_lowercase().replace('\\', "/");
    if let Some(file) = driver(&lower) {
        return Some(Suspect::Driver(file));
    }
    // the bundle's name, as the folder ends ("…/Acme Compressor.vst3/Contents/…")
    let bundle = |ext: &str| {
        let normal = path.replace('\\', "/");
        normal
            .split('/')
            .find(|part| part.to_lowercase().ends_with(ext))
            .map(|part| part[..part.len() - ext.len()].to_string())
    };
    if let Some(name) = bundle(".vst3") {
        return Some(Suspect::Vst3(name));
    }
    if let Some(name) = bundle(".component").or_else(|| bundle(".appex")) {
        return Some(Suspect::AudioUnit(name));
    }
    if lower.contains("chromium embedded framework") || lower.ends_with("/libcef.dll") {
        return Some(Suspect::Browser);
    }
    None
}

/// macOS: the exception in words.
#[cfg(target_os = "macos")]
fn describe_mac(exception: Option<crash_context::ExceptionInfo>) -> String {
    let Some(e) = exception else { return "unknown".into() };
    let name = match e.kind {
        1 => "EXC_BAD_ACCESS",
        2 => "EXC_BAD_INSTRUCTION",
        3 => "EXC_ARITHMETIC",
        5 => "EXC_SOFTWARE",
        6 => "EXC_BREAKPOINT",
        10 => "EXC_CRASH",
        11 => "EXC_RESOURCE",
        12 => "EXC_GUARD",
        _ => "exception",
    };
    match (e.kind, e.subcode) {
        // a Unix signal (crash-handler raises SIGABRT as this)
        (5, Some(6)) if e.code == 0x10003 => "SIGABRT (abort)".into(),
        (1, Some(address)) => format!("{name} (code {:#x}) at {address:#x}", e.code),
        (_, Some(sub)) => format!("{name} (code {:#x}, {sub:#x})", e.code),
        _ => format!("{name} (code {:#x})", e.code),
    }
}

/// Windows: the exception code in words.
#[cfg(windows)]
fn describe_windows(code: i32) -> String {
    let code = code as u32;
    let name = match code {
        0xC000_0005 => "access violation",
        0xC000_001D => "illegal instruction",
        0xC000_0094 => "integer division by zero",
        0xC000_00FD => "stack overflow",
        0xC000_0409 => "stack buffer overrun (fail fast)",
        0xC000_0374 => "heap corruption",
        0x8000_0003 => "breakpoint",
        0xE06D_7363 => "C++ exception",
        0x4000_0015 => "abort",
        _ => "exception",
    };
    format!("{name} ({code:#010x})")
}
