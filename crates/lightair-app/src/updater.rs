//! Updates: the newest release's manifest (`latest.json` on GitHub Releases, made and signed by
//! `cargo xtask update-manifest` in the release workflow), checked at launch and every six
//! hours; installing it on request (Settings › About).
//!
//! Nothing is trusted that the update key didn't sign: the manifest's signature (Ed25519, the
//! public key below), the download's SHA-256 from it, and the new version's own code signature,
//! which must be valid and from the same developer as the running app's (macOS: the team;
//! Windows: the Authenticode certificate's subject, when this copy is signed). The update is
//! staged and waits for Lightair to quit, so it never installs while Lightair is live or
//! recording: macOS swaps the app, Windows runs the installer silently in the mode it was
//! installed in. Lightair opens again only when it quit to install (`restart_after`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::Value;
use sha2::Digest;

/// The update key's public half (hex), written by `cargo xtask update-key`. Empty: this build
/// doesn't update itself.
pub const PUBLIC_KEY: &str = "8cf309e5f6db29b3a0446f45d2512157486cf586a82e828d4fe0f8e3b6021ef7";

/// The newest finished release's manifest (GitHub's "latest" is never a pre-release).
const MANIFEST: &str = "https://github.com/Lightair-Project/lightair/releases/latest/download/latest.json";
/// The repository's releases feed, newest first, betas (pre-releases) included: where the beta
/// channel looks. Not GitHub's API, whose unauthenticated limit (60 an hour) is per address, and
/// many people share one; the feed also lists tags whose release isn't out yet, so the newest
/// few are tried in turn.
const FEED: &str = "https://github.com/Lightair-Project/lightair/releases.atom";
const FEED_ENTRIES: usize = 6;
const DOWNLOADS: &str = "https://github.com/Lightair-Project/lightair/releases/download";

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(String),
    /// Downloaded, checked and staged (the version): it installs once Lightair quits.
    Ready(String),
    /// Quitting to install it: the new version opens.
    Installing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    url: String,
    sha256: String,
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Updates from betas too, not only from finished releases (`set_beta`).
static BETA: AtomicBool = AtomicBool::new(false);
/// The staged update's folder, where `restart_after` leaves its mark.
static STAGED: Mutex<Option<PathBuf>> = Mutex::new(None);
/// In the staged update's folder: Lightair quit to install it, so it opens again afterwards.
const RESTART: &str = "restart";

pub fn state() -> State {
    STATE.lock().clone()
}

fn set(s: State) {
    *STATE.lock() = s;
}

/// Whether this build can update itself (it has the update key).
pub fn enabled() -> bool {
    PUBLIC_KEY.len() == 64
}

/// A version as semantic versioning orders it ("v" or not): 1.0.0-beta.1 < 1.0.0-beta.2 <
/// 1.0.0 < 1.0.1; `None` when it isn't one (never newer than anything).
fn version(v: &str) -> Option<semver::Version> {
    semver::Version::parse(v.trim().trim_start_matches('v')).ok()
}

/// This copy is a beta (its version has a pre-release part: 1.0.0-beta.1).
pub fn running_beta() -> bool {
    version(env!("CARGO_PKG_VERSION")).is_some_and(|v| !v.pre.is_empty())
}

/// Updates from betas too (`true`), or from finished releases only. A copy that leaves the
/// betas isn't taken back to an older finished release: it waits for one newer than itself.
pub fn set_beta(on: bool) {
    BETA.store(on, Ordering::Release);
}

pub fn beta() -> bool {
    BETA.load(Ordering::Acquire)
}

/// The newest release's manifest and where it came from: the newest release with one, betas
/// included, on the beta channel; the newest finished release's otherwise.
fn newest_manifest() -> Result<(String, Vec<u8>), String> {
    if !beta() {
        return lightair_live::download(MANIFEST, 1 << 20).map(|b| (MANIFEST.to_string(), b));
    }
    let feed = String::from_utf8_lossy(&lightair_live::download(FEED, 4 << 20)?).into_owned();
    let mut tags: Vec<&str> = Vec::new();
    for part in feed.split("/releases/tag/").skip(1) {
        let tag = part.split(['"', '<', ' ']).next().unwrap_or("");
        if !tag.is_empty() && !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let mut last = "the releases feed lists no release".to_string();
    for tag in tags.into_iter().take(FEED_ENTRIES) {
        let url = format!("{DOWNLOADS}/{tag}/latest.json");
        match lightair_live::download(&url, 1 << 20) {
            Ok(bytes) => return Ok((url, bytes)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn platform() -> &'static str {
    if cfg!(windows) { "windows" } else { "macos" }
}

/// The manifest, once its signature checks out: the release for this platform, if newer.
fn newest() -> Result<Option<Release>, String> {
    let key: [u8; 32] = (0..32).filter_map(|i| u8::from_str_radix(PUBLIC_KEY.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Vec<u8>>().try_into().map_err(|_| "no update key in this build".to_string())?;
    let (manifest, bytes) = newest_manifest()?;
    let sig = lightair_live::download(&format!("{manifest}.sig"), 4096)?;
    if !lightair_live::rules::verify(&key, &bytes, &String::from_utf8_lossy(&sig)) {
        return Err("the update's manifest isn't signed by Lightair's key".into());
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let latest = v["version"].as_str().unwrap_or("");
    if version(latest) <= version(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let a = &v["assets"][platform()];
    let (Some(url), Some(sha)) = (a["url"].as_str(), a["sha256"].as_str()) else { return Ok(None) };
    Ok(Some(Release {
        version: latest.to_string(),
        notes: v["notes"].as_str().unwrap_or("").to_string(),
        page: v["page"].as_str().unwrap_or("").to_string(),
        url: url.to_string(),
        sha256: sha.to_lowercase(),
    }))
}

/// Looks for an update now (in the background).
pub fn check() {
    if !enabled() || matches!(state(), State::Checking | State::Downloading(_) | State::Ready(_) | State::Installing) {
        return;
    }
    set(State::Checking);
    std::thread::spawn(|| {
        set(match newest() {
            Ok(Some(r)) => State::Available(r),
            Ok(None) => State::UpToDate,
            Err(e) => {
                tracing::info!(%e, "update check");
                State::Failed(e)
            }
        });
    });
}

/// Checks at launch (after a moment) and every six hours while `auto()` says so.
pub fn start(auto: impl Fn() -> bool + Send + 'static) {
    if !enabled() || STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(15));
        loop {
            if auto()
                && !matches!(state(), State::Available(_) | State::Downloading(_) | State::Ready(_) | State::Installing)
            {
                check();
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

/// Downloads, checks and stages the update, and starts what installs it once Lightair has quit
/// (State::Ready). It doesn't quit Lightair: `restart_after`, then quit, to install it now.
pub fn install() -> Result<(), String> {
    let State::Available(r) = state() else { return Err("no update to install".into()) };
    set(State::Downloading(r.version.clone()));
    let result = (|| -> Result<PathBuf, String> {
        #[cfg(windows)]
        let mode = match install_mode() {
            Some(mode) => mode,
            None => {
                if !r.page.is_empty() {
                    let _ = hidden("explorer.exe").arg(&r.page).spawn();
                }
                return Err("this copy wasn't installed by Lightair's installer: get the new one from its page".into());
            }
        };
        let bytes = lightair_live::download(&r.url, 2 << 30)?;
        if format!("{:x}", sha2::Sha256::digest(&bytes)) != r.sha256 {
            return Err("the download doesn't match the signed manifest".into());
        }
        let dir = std::env::temp_dir().join(format!("lightair-update-{}", r.version));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        stage(&dir, &bytes, mode)?;
        #[cfg(not(windows))]
        stage(&dir, &bytes)?;
        Ok(dir)
    })();
    match result {
        Ok(dir) => {
            *STAGED.lock() = Some(dir);
            set(State::Ready(r.version));
            Ok(())
        }
        Err(e) => {
            set(State::Failed(e.clone()));
            Err(e)
        }
    }
}

/// With an update staged: Lightair opens again once it's installed. Then quit to install it.
pub fn restart_after() {
    if let Some(dir) = STAGED.lock().as_ref() {
        let _ = std::fs::write(dir.join(RESTART), b"");
    }
    set(State::Installing);
}

fn run(cmd: &mut std::process::Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The running Lightair.app.
#[cfg(target_os = "macos")]
fn this_app() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()?.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Its code signature's team (None: not signed by a team, a development build).
#[cfg(target_os = "macos")]
fn team(app: &Path) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/codesign").args(["-dv", "--verbose=2"]).arg(app).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines().find_map(|l| l.strip_prefix("TeamIdentifier=")).map(str::trim).filter(|t| *t != "not set").map(String::from)
}

/// Checks the new app and starts the swap that waits for Lightair to quit; it opens the new
/// version if Lightair quit to install it (`RESTART` in `dir`).
#[cfg(target_os = "macos")]
fn stage(dir: &Path, dmg_bytes: &[u8]) -> Result<(), String> {
    let app = this_app().ok_or("Lightair isn't running from an app bundle")?;
    let ours = team(&app).ok_or("this copy isn't signed for release: install the update from its page")?;
    let dmg = dir.join("Lightair.dmg");
    std::fs::write(&dmg, dmg_bytes).map_err(|e| e.to_string())?;
    let mount = dir.join("mount");
    run(std::process::Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mount).arg(&dmg))?;
    let staged = dir.join("Lightair.app");
    let copied = run(std::process::Command::new("/usr/bin/ditto").arg(mount.join("Lightair.app")).arg(&staged));
    let _ = run(std::process::Command::new("/usr/bin/hdiutil").args(["detach", "-quiet"]).arg(&mount));
    copied?;
    run(std::process::Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&staged)).map_err(|e| format!("the new version's signature isn't valid: {e}"))?;
    if team(&staged).as_deref() != Some(ours.as_str()) {
        return Err("the new version isn't signed by the same developer".into());
    }
    // the folder Lightair is in must take the new one (else: install it by hand)
    let parent = app.parent().ok_or("no folder")?;
    let probe = parent.join(".lightair-update-probe");
    if std::fs::write(&probe, b"").is_err() {
        let _ = std::process::Command::new("/usr/bin/open").arg(&dmg).spawn();
        return Err(format!("Lightair can't replace itself in {}: the disk image is open, drag Lightair to Applications", parent.display()));
    }
    let _ = std::fs::remove_file(probe);
    let script = dir.join("swap.sh");
    let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nwhile kill -0 {pid} 2>/dev/null; do sleep 0.2; done\nAPP={app}\nrm -rf \"$APP.old\"\nif mv \"$APP\" \"$APP.old\" && /usr/bin/ditto {new} \"$APP\"; then rm -rf \"$APP.old\"; else rm -rf \"$APP\"; mv \"$APP.old\" \"$APP\"; fi\n/usr/bin/xattr -dr com.apple.quarantine \"$APP\" 2>/dev/null\nif [ -e {restart} ]; then /usr/bin/open \"$APP\"; fi\n",
            pid = std::process::id(),
            app = q(&app),
            new = q(&staged),
            restart = q(&dir.join(RESTART)),
        ),
    )
    .map_err(|e| e.to_string())?;
    std::process::Command::new("/bin/sh").arg(&script).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// Inno Setup's uninstall entry for Lightair (its AppId in packaging/windows/lightair.iss), in
/// HKLM when installed for every user, in HKCU when for this user only.
#[cfg(windows)]
const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6B0E7F2A-3C41-4B8E-9A55-1F0C2D7E8A31}_is1";

/// A command run without a console window (Lightair is a windowed program: each console
/// program it starts would flash one).
#[cfg(windows)]
fn hidden(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// PowerShell running `script` (given encoded, so nothing in it needs quoting; paths go in
/// through environment variables), its output in UTF-8.
#[cfg(windows)]
fn powershell(script: &str) -> std::process::Command {
    use base64::Engine;
    let script = format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8\n{script}");
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut cmd = hidden("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
        .arg(base64::engine::general_purpose::STANDARD.encode(utf16));
    cmd
}

/// How the installer put this copy here, as its command line says it: for every user
/// (`/ALLUSERS`, Program Files, Windows asks for administrator rights) or for this user only
/// (`/CURRENTUSER`). None: no uninstall entry names this folder (a copy run from elsewhere).
#[cfg(windows)]
fn install_mode() -> Option<&'static str> {
    let exe = std::env::current_exe().ok()?;
    let folder = exe.parent()?;
    if !folder.join("unins000.exe").exists() {
        return None;
    }
    let here = folder.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let script = format!(
        "foreach ($hive in 'HKLM', 'HKCU') {{\n\
         $entry = Get-ItemProperty -LiteralPath \"$($hive):\\{UNINSTALL_KEY}\" -ErrorAction SilentlyContinue\n\
         if ($entry) {{ \"$hive|$($entry.InstallLocation)\" }}\n\
         }}"
    );
    let out = run(&mut powershell(&script)).ok()?;
    out.lines().find_map(|line| {
        let (hive, location) = line.trim().split_once('|')?;
        if location.trim_end_matches('\\').to_lowercase() != here {
            return None;
        }
        match hive {
            "HKLM" => Some("/ALLUSERS"),
            "HKCU" => Some("/CURRENTUSER"),
            _ => None,
        }
    })
}

/// Checks the installer (signed by the same subject as this copy, when this copy is signed) and
/// starts what runs it once Lightair has quit: silently, in the mode this copy was installed in;
/// it opens Lightair again if Lightair quit to install it (`RESTART` in `dir`).
#[cfg(windows)]
fn stage(dir: &Path, setup_bytes: &[u8], mode: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let setup = dir.join("Lightair-setup.exe");
    std::fs::write(&setup, setup_bytes).map_err(|e| e.to_string())?;
    let signature = run(powershell(
        "$ours = Get-AuthenticodeSignature -LiteralPath $env:LIGHTAIR_EXE\n\
         if ($ours.Status -ne 'Valid') { 'unsigned'; exit }\n\
         $new = Get-AuthenticodeSignature -LiteralPath $env:LIGHTAIR_SETUP\n\
         if ($new.Status -ne 'Valid') { 'invalid'; exit }\n\
         if ($new.SignerCertificate.Subject -ne $ours.SignerCertificate.Subject) { 'other'; exit }\n\
         'same'",
    )
    .env("LIGHTAIR_EXE", &exe)
    .env("LIGHTAIR_SETUP", &setup))?;
    match signature.trim() {
        "unsigned" | "same" => {}
        "invalid" => return Err("the new version's signature isn't valid".into()),
        "other" => return Err("the new version isn't signed by the same developer".into()),
        other => return Err(format!("couldn't check the new version's signature ({other})")),
    }
    powershell(
        "$ErrorActionPreference = 'SilentlyContinue'\n\
         while (Get-Process -Id $env:LIGHTAIR_PID) { Start-Sleep -Milliseconds 200 }\n\
         $arguments = @('/SILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CLOSEAPPLICATIONS', $env:LIGHTAIR_MODE)\n\
         if (Test-Path -LiteralPath $env:LIGHTAIR_RESTART) { $arguments += '/RESTART=1' }\n\
         Start-Process -FilePath $env:LIGHTAIR_SETUP -ArgumentList $arguments",
    )
    .env("LIGHTAIR_PID", std::process::id().to_string())
    .env("LIGHTAIR_MODE", mode)
    .env("LIGHTAIR_SETUP", &setup)
    .env("LIGHTAIR_RESTART", dir.join(RESTART))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn stage(_: &Path, _: &[u8]) -> Result<(), String> {
    Err("updates install on macOS and Windows".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare() {
        assert!(super::version("0.2.0") > super::version("0.1.9"));
        assert!(super::version("v1.0.0") > super::version("0.99.99"));
        assert_eq!(super::version("0.1.0"), super::version("0.1.0"));
        assert!(super::version("0.1.1-beta") > super::version("0.1.0"));
    }
}
