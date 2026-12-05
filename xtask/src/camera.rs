//! The macOS virtual camera inside Lightair.app (docs/15-platform-distribution-licensing.md,
//! "macOS bundle layout"): the camera extension (modules/lightair-virtual-camera) compiled with
//! xcodebuild and put in `Contents/Library/SystemExtensions/<app id>.camera.systemextension`,
//! with the provisioning profile that lets the app install it
//! (`com.apple.developer.system-extension.install`, a restricted entitlement) as
//! `Contents/embedded.provisionprofile`. Lightair activates the extension itself
//! (lightair-host's `vcam_mac`).
//!
//! The profiles: `LIGHTAIR_APP_PROFILE` and `LIGHTAIR_CAMERA_PROFILE` (paths), else the newest
//! valid one for the bundle id and the signing identity's kind (Developer ID or development) in
//! Xcode's and the system's profile folders. When the app has none, the module's Host target (a
//! stand-in with the app's bundle id) is built with automatic signing, which makes Xcode create
//! it: a development profile from a build, a Developer ID one from an archive exported for
//! Developer ID (both need the team's account signed in to Xcode). The extension needs no
//! profile of its own (Xcode gives it none); one found is embedded. Without the app's profile the
//! app is built without the camera, with a warning.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{root, run};

/// What signing needs once the camera is in the app: the extension is signed (with its
/// entitlements) after everything else inside the app and before the app, which gets
/// `app_entitlements` added to its own.
pub struct Embedded {
    pub extension: PathBuf,
    pub extension_entitlements: String,
    /// `<key>` lines for the app's entitlements dictionary.
    pub app_entitlements: String,
}

/// A number that rises with every commit: the app's and the extension's `CFBundleVersion`
/// (macOS replaces an active extension only when its version differs).
pub fn build_number() -> String {
    Command::new("git")
        .current_dir(root())
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| "1".into())
}

/// Builds the camera extension and puts it, unsigned, into `contents` (`Lightair.app/Contents`,
/// whose bundle id is `app_id`), with the provisioning profiles, for signing with `identity`.
/// `None` (after a warning) when it can't be signed: an ad hoc identity, no team, no profile.
pub fn embed(contents: &Path, app_id: &str, identity: &str) -> anyhow::Result<Option<Embedded>> {
    let warn = |why: &str| eprintln!("warning: building Lightair without the virtual camera: {why}");
    if identity == "-" {
        warn("signed ad hoc (the camera needs a provisioning profile, so a real identity)");
        return Ok(None);
    }
    let developer_id = identity_line(identity).is_some_and(|l| l.contains("\"Developer ID Application:"));
    let Some(team) = team(identity, developer_id) else {
        warn("no team for the signing identity (set LIGHTAIR_TEAM)");
        return Ok(None);
    };
    let Some(xcodegen) = xcodegen() else {
        warn("XcodeGen isn't installed (brew install xcodegen)");
        return Ok(None);
    };
    let ext_id = format!("{app_id}.camera");
    let kind = if developer_id { "Developer ID" } else { "development" };
    let src = root().join("modules/lightair-virtual-camera");
    let out = root().join("target/virtual-camera").join(app_id);
    std::fs::create_dir_all(&out)?;
    run(Command::new(xcodegen)
        .env("LIGHTAIR_APP_ID", app_id)
        .args(["generate", "--quiet", "--spec"])
        .arg(src.join("project.yml"))
        .arg("--project")
        .arg(&out)
        .arg("--project-root")
        .arg(&src))?;
    let settings = [
        format!("DEVELOPMENT_TEAM={team}"),
        // (set by Xcode only when it signs: the extension's mach service name starts with it)
        format!("TeamIdentifierPrefix={team}."),
        format!("MARKETING_VERSION={}", crate::numeric_version(env!("CARGO_PKG_VERSION"))),
        format!("CURRENT_PROJECT_VERSION={}", build_number()),
        format!("LIGHTAIR_VC_SRC={}", src.display()),
    ];
    let xcodebuild = || {
        let mut cmd = Command::new("xcodebuild");
        cmd.current_dir(&out)
            .args(["-project", "LightairVirtualCamera.xcodeproj", "-configuration", "Release", "-quiet"])
            .arg("-derivedDataPath")
            .arg(out.join("build"))
            .args(&settings);
        cmd
    };

    let mut app_profile = profile("LIGHTAIR_APP_PROFILE", app_id, &team, developer_id, identity, true);
    if app_profile.is_none() {
        eprintln!(
            "no {kind} provisioning profile for {app_id} with the System Extension capability: asking Xcode to make one"
        );
        let made = if developer_id {
            let archive = out.join("build/Host.xcarchive");
            let options = out.join("build/export.plist");
            std::fs::create_dir_all(out.join("build"))?;
            std::fs::write(&options, export_options(&team))?;
            run(xcodebuild()
                .args(["-scheme", "Host", "-allowProvisioningUpdates", "-archivePath"])
                .arg(&archive)
                .arg("archive"))
            .and_then(|()| {
                let _ = std::fs::remove_dir_all(out.join("build/export"));
                run(Command::new("xcodebuild")
                    .args(["-exportArchive", "-allowProvisioningUpdates", "-archivePath"])
                    .arg(&archive)
                    .arg("-exportPath")
                    .arg(out.join("build/export"))
                    .arg("-exportOptionsPlist")
                    .arg(&options))
            })
        } else {
            run(xcodebuild().args(["-scheme", "Host", "-allowProvisioningUpdates", "build"]))
        };
        if let Err(e) = made {
            eprintln!("Xcode couldn't make the profile: {e:#}");
        }
        app_profile = profile("LIGHTAIR_APP_PROFILE", app_id, &team, developer_id, identity, true);
    }
    let Some(app_profile) = app_profile else {
        warn(&format!(
            "no {kind} provisioning profile for {app_id}. Sign in to Xcode (Settings › Accounts) with the team's \
             account and run again, or make one at developer.apple.com: Identifiers › {app_id} with the System \
             Extension capability, then Profiles › + › {}, and set LIGHTAIR_APP_PROFILE to the downloaded file",
            if developer_id { "Developer ID" } else { "macOS App Development" }
        ));
        return Ok(None);
    };
    let camera_profile = profile("LIGHTAIR_CAMERA_PROFILE", &ext_id, &team, developer_id, identity, false);

    // the extension, compiled (xtask signs it, inside the app)
    run(xcodebuild().args(["-scheme", "Extension", "CODE_SIGNING_ALLOWED=NO", "build"]))?;
    let built = out.join(format!("build/Build/Products/Release/{ext_id}.systemextension"));
    let into = contents.join("Library/SystemExtensions").join(format!("{ext_id}.systemextension"));
    std::fs::create_dir_all(into.parent().unwrap())?;
    let _ = std::fs::remove_dir_all(&into);
    run(Command::new("ditto").arg(&built).arg(&into))?;
    std::fs::copy(&app_profile, contents.join("embedded.provisionprofile"))?;
    let identifiers = |id: &str| {
        format!(
            "\t<key>com.apple.application-identifier</key><string>{team}.{id}</string>\n\
             \t<key>com.apple.developer.team-identifier</key><string>{team}</string>\n"
        )
    };
    let mut ext_keys = format!(
        "\t<key>com.apple.security.app-sandbox</key><true/>\n\
         \t<key>com.apple.security.application-groups</key><array><string>{team}.{ext_id}</string></array>\n"
    );
    if let Some(p) = &camera_profile {
        std::fs::copy(p, into.join("Contents/embedded.provisionprofile"))?;
        ext_keys += &identifiers(&ext_id);
    }
    eprintln!(
        "virtual camera: {ext_id} with {}{}",
        app_profile.display(),
        camera_profile.as_ref().map(|p| format!(" and {}", p.display())).unwrap_or_default()
    );
    Ok(Some(Embedded {
        extension: into,
        extension_entitlements: plist(&ext_keys),
        app_entitlements: format!(
            "\t<key>com.apple.developer.system-extension.install</key><true/>\n{}",
            identifiers(app_id)
        ),
    }))
}

/// XcodeGen, on PATH or where Homebrew puts it.
fn xcodegen() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|d| d.join("xcodegen"))
        .find(|p| p.is_file())
}

/// An entitlements plist of `keys`.
pub fn plist(keys: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n{keys}</dict>\n</plist>\n"
    )
}

fn export_options(team: &str) -> String {
    plist(&format!(
        "\t<key>method</key><string>developer-id</string>\n\
         \t<key>signingStyle</key><string>automatic</string>\n\
         \t<key>teamID</key><string>{team}</string>\n"
    ))
}

/// `security find-identity`'s line for `identity` (its SHA-1 or its name).
fn identity_line(identity: &str) -> Option<String> {
    let out = Command::new("security").args(["find-identity", "-v", "-p", "codesigning"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find(|l| l.contains(identity)).map(str::to_string)
}

/// The signing identity's team: `LIGHTAIR_TEAM`, a Developer ID's own (in its name), else the
/// Apple Development certificate's.
fn team(identity: &str, developer_id: bool) -> Option<String> {
    if let Some(team) = std::env::var("LIGHTAIR_TEAM").ok().filter(|t| !t.is_empty()) {
        return Some(team);
    }
    if developer_id {
        let line = identity_line(identity)?;
        let inner = line.rsplit_once('(')?.1.split_once(')')?.0.to_string();
        return (inner.len() == 10).then_some(inner);
    }
    development_team()
}

/// The team of the keychain's Apple Development certificate (its subject's OU).
fn development_team() -> Option<String> {
    let pem = Command::new("security").args(["find-certificate", "-c", "Apple Development", "-p"]).output().ok()?;
    let mut x509 = Command::new("openssl")
        .args(["x509", "-noout", "-subject"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    use std::io::Write;
    x509.stdin.take()?.write_all(&pem.stdout).ok()?;
    let out = x509.wait_with_output().ok()?;
    let subject = String::from_utf8_lossy(&out.stdout).into_owned();
    let ou = subject
        .split(['/', ','])
        .map(str::trim)
        .find_map(|p| p.strip_prefix("OU=").or_else(|| p.strip_prefix("OU = ")))?;
    let team: String = ou.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    (team.len() == 10).then_some(team)
}

/// The provisioning profile for `id`: the path in `env`, else the newest one installed that is for
/// the team, of the identity's kind, unexpired, and lists the identity's certificate (and, with
/// `install`, allows installing system extensions).
fn profile(env: &str, id: &str, team: &str, developer_id: bool, identity: &str, install: bool) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env).filter(|p| !p.is_empty()).map(PathBuf::from) {
        let ok = decode(&path).is_some_and(|xml| {
            element_after(&xml, "com.apple.application-identifier").as_deref() == Some(&format!("{team}.{id}"))
        });
        if !ok {
            eprintln!("warning: {env}={} isn't a profile for {team}.{id}", path.display());
            return None;
        }
        return Some(path);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let now = Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let identity_sha = (identity.len() == 40 && identity.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| identity.to_ascii_uppercase());
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for dir in ["Library/Developer/Xcode/UserData/Provisioning Profiles", "Library/MobileDevice/Provisioning Profiles"]
    {
        for entry in std::fs::read_dir(home.join(dir)).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "provisionprofile") {
                continue;
            }
            let Some(xml) = decode(&path) else { continue };
            let expires = element_after(&xml, "ExpirationDate").unwrap_or_default();
            let all_devices = element_after(&xml, "ProvisionsAllDevices").as_deref() == Some("<true/>");
            let fits = element_after(&xml, "com.apple.application-identifier").as_deref()
                == Some(&format!("{team}.{id}"))
                && all_devices == developer_id
                && (developer_id || xml.contains("<key>ProvisionedDevices</key>"))
                && expires.as_str() > now.as_str()
                && (!install
                    || element_after(&xml, "com.apple.developer.system-extension.install").as_deref()
                        == Some("<true/>"))
                && identity_sha.as_ref().is_none_or(|sha| certificates(&xml).iter().any(|c| c == sha));
            if fits {
                found.push((expires, path));
            }
        }
    }
    found.into_iter().max().map(|(_, p)| p)
}

/// A profile's contents (its signed plist, decoded).
fn decode(path: &Path) -> Option<String> {
    let out = Command::new("security").args(["cms", "-D", "-i"]).arg(path).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The element after `<key>{key}</key>` in a plist's text: `<string>…</string>`, `<true/>`, ….
fn element_after(xml: &str, key: &str) -> Option<String> {
    let rest = &xml[xml.find(&format!("<key>{key}</key>"))? + key.len() + 11..];
    let rest = rest.trim_start();
    let tag = &rest[1..rest.find('>')?];
    let end = if tag.ends_with('/') { rest.find('>')? + 1 } else { rest.find(&format!("</{tag}>"))? + tag.len() + 3 };
    let element = &rest[..end];
    // a date or a string: its text
    Some(match element.strip_prefix(&format!("<{tag}>")).and_then(|e| e.strip_suffix(&format!("</{tag}>"))) {
        Some(text) if tag == "date" || tag == "string" => text.to_string(),
        _ => element.to_string(),
    })
}

/// The SHA-1s (upper case hex) of the certificates a profile lists.
fn certificates(xml: &str) -> Vec<String> {
    use base64::Engine;
    let Some(list) = element_after(xml, "DeveloperCertificates") else { return Vec::new() };
    list.split("<data>")
        .skip(1)
        .filter_map(|d| d.split("</data>").next())
        .filter_map(|b64| {
            base64::engine::general_purpose::STANDARD.decode(b64.split_whitespace().collect::<String>()).ok()
        })
        .filter_map(|der| {
            use std::io::Write;
            let mut sha = Command::new("shasum")
                .args(["-a", "1"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .ok()?;
            sha.stdin.take()?.write_all(&der).ok()?;
            let out = sha.wait_with_output().ok()?;
            Some(String::from_utf8_lossy(&out.stdout).split_whitespace().next()?.to_ascii_uppercase())
        })
        .collect()
}
