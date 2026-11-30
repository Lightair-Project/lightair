//! The app's licences (docs/15-platform-distribution-licensing.md, "Licensing"): written into
//! `Contents/Resources/Licences` by `bundle` and `dist`, and listed in Settings › About ›
//! Licences. One text file per part: Lightair's own licence, where its source is (with the written
//! offer for the copyleft parts it ships), every third-party Rust crate compiled in, Chromium's
//! credits, the command-line tools and their libraries, PiAir and what it bundles, the trackers'
//! models, and the third-party code inside Lightair's own crates. What's written depends on what
//! the bundle holds, so a development bundle without the tools lists fewer.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;

use super::{cargo, cef_dir, root};

/// Texts the generator needs that no dependency carries (fetched from each project's own
/// repository): `xtask/licences/`.
fn stock(name: &str) -> anyhow::Result<String> {
    let path = root().join("xtask/licences").join(name);
    std::fs::read_to_string(&path).with_context(|| path.display().to_string())
}

/// Lightair's own crates with third-party parts, by the name the Licences page shows.
const OWN_WITH_NOTICES: &[(&str, &str)] = &[
    ("lightair-isolate", "Voice isolation"),
    ("lightair-moc3", "Live2D avatars (moc3 runtime)"),
    ("lightair-inochi2d", "Inochi2D avatars (runtime)"),
    ("lightair-avatar", "UMA avatars (runtime)"),
    ("lightair-engine", "Camera looks (face model)"),
];

const SEPARATOR: &str = "\n\n----------------------------------------------------------------------\n\n";

/// Writes the licences for the bundle whose `Contents` is `contents` into `dir`.
pub(crate) fn write(contents: &Path, dir: &Path) -> anyhow::Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let root = root();
    let mut copyleft: Vec<String> = Vec::new();

    // Lightair
    let gpl = std::fs::read_to_string(root.join("LICENSE"))?;
    std::fs::write(
        dir.join("Lightair.txt"),
        format!(
            "Lightair is free software: you can redistribute it and/or modify it under the terms of the\n\
             GNU General Public License as published by the Free Software Foundation, either version 3 of\n\
             the License, or (at your option) any later version. Its source is listed in \"Source code\".\n\
             {SEPARATOR}{gpl}"
        ),
    )?;

    // the Rust crates compiled in, and Lightair's own crates' third-party parts
    let crates = rust_crates()?;
    std::fs::write(dir.join("Rust crates.txt"), crates.text)?;
    for (krate, label, text) in crates.own_notices {
        std::fs::write(
            dir.join(format!("{label}.txt")),
            format!("Lightair's `{krate}` crate includes third-party work:{SEPARATOR}{text}"),
        )?;
    }

    // Chromium
    let chromium = contents.join("Frameworks/Chromium Embedded Framework.framework");
    if chromium.exists() {
        let credits = std::fs::read_dir(cef_dir())
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|v| std::fs::read_dir(v.path()).into_iter().flatten().flatten())
            .map(|p| p.path().join("CREDITS.html"))
            .find(|p| p.exists() && p.to_string_lossy().contains("macos"));
        let credits = credits.context("Chromium is bundled but its CREDITS.html isn't in target/cef")?;
        std::fs::copy(credits, dir.join("Chromium.html"))?;
    }

    // the command-line tools and the libraries that came with them (Homebrew's builds)
    if let Some((text, gpl_parts)) = homebrew_parts(contents)? {
        std::fs::write(dir.join("FFmpeg, whisper.cpp and their libraries.txt"), text)?;
        copyleft.extend(gpl_parts);
    }

    // PiAir
    if contents.join("MacOS/piair").exists() {
        let (text, piair_rev, piair_copyleft) = piair()?;
        std::fs::write(dir.join("PiAir.txt"), text)?;
        copyleft.extend(piair_copyleft);
        copyleft.push(format!(
            "- PiAir (MIT), built from https://github.com/Lightair-Project/piair at {piair_rev}: it bundles Bun,\n  \
             which statically links JavaScriptCore and WebKit (LGPL-2) and tinycc (LGPL-2.1). Bun's\n  \
             patched WebKit and how to relink Bun with changes: https://github.com/oven-sh/webkit and Bun's\n  \
             licence (in \"PiAir\")."
        ));
    }

    // the trackers' models
    let models = root.join("modules/lightair-effect-stack/data/models/NOTICE.md");
    if models.exists() {
        std::fs::write(
            dir.join("Tracker models.txt"),
            format!(
                "{}{SEPARATOR}YuNet face detector:{SEPARATOR}{}{SEPARATOR}The Google MediaPipe models, under the Apache License 2.0:{SEPARATOR}{}",
                std::fs::read_to_string(models)?,
                stock("yunet-LICENSE.txt")?,
                stock("Apache-2.0.txt")?
            ),
        )?;
    }

    // the web widgets' jQuery (inside lightair-widgets)
    std::fs::write(
        dir.join("jQuery (web widgets).txt"),
        format!(
            "Lightair's widgets bundle jQuery 3.7.1 (crates/lightair-widgets/assets/jquery-3.7.1.min.js in\n\
             lightair-core), unchanged.{SEPARATOR}{}",
            stock("jquery-3.7.1-LICENSE.txt")?
        ),
    )?;

    // platform logos (public domain; listed for where they come from)
    let logos = root.join("crates/lightair-app/assets/icons/platforms/SOURCE.md");
    if logos.exists() {
        std::fs::write(dir.join("Platform logos.txt"), std::fs::read_to_string(logos)?)?;
    }

    // where the source is, and the written offer
    std::fs::write(dir.join("Source code.txt"), source_text(&copyleft)?)?;
    Ok(())
}

// ---- Rust crates ----

struct Crates {
    text: String,
    own_notices: Vec<(String, String, String)>,
}

fn host() -> anyhow::Result<String> {
    let out = Command::new("rustc").arg("-vV").output()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
        .context("rustc didn't say its host")
}

fn licence_files(dir: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            let wanted = ["license", "licence", "copying", "notice", "copyright", "unlicense"]
                .iter()
                .any(|p| lower.starts_with(p));
            let small = e.metadata().is_ok_and(|m| m.len() < 300_000);
            if !wanted || !small {
                return None;
            }
            std::fs::read_to_string(e.path()).ok().map(|t| (name, t))
        })
        .collect();
    out.sort();
    out
}

fn rust_crates() -> anyhow::Result<Crates> {
    let root = root();
    let core = root.join("../lightair-core").canonicalize().unwrap_or_default();
    let out =
        cargo().args(["metadata", "--format-version", "1", "--offline", "--filter-platform", &host()?]).output()?;
    anyhow::ensure!(out.status.success(), "cargo metadata failed");
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let packages: HashMap<&str, &serde_json::Value> =
        meta["packages"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_str()?, p))).collect();
    let nodes: HashMap<&str, &serde_json::Value> = meta["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    // what the shipped programs are built from: their normal dependencies, transitively
    let roots = ["lightair-app", "lightair-web-helper", "lightair-sandbox"];
    let mut todo: Vec<&str> =
        packages.iter().filter(|(_, p)| roots.contains(&p["name"].as_str().unwrap_or(""))).map(|(id, _)| *id).collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in nodes.get(id).and_then(|n| n["deps"].as_array()).into_iter().flatten() {
            let normal = dep["dep_kinds"].as_array().into_iter().flatten().any(|k| k["kind"].is_null());
            if normal && let Some(pkg) = dep["pkg"].as_str() {
                todo.push(pkg);
            }
        }
    }
    // grouped by identical licence texts, so a text shared by a hundred crates appears once
    let mut by_text: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut without: Vec<String> = Vec::new();
    let mut own_notices = Vec::new();
    let mut count = 0;
    for id in &seen {
        let p = packages[id];
        let name = p["name"].as_str().unwrap_or("");
        let version = p["version"].as_str().unwrap_or("");
        let manifest = PathBuf::from(p["manifest_path"].as_str().unwrap_or(""));
        let dir = manifest.parent().unwrap_or(Path::new("")).to_path_buf();
        let source = p["source"].as_str().unwrap_or("");
        let in_root = dir.starts_with(&root) && !dir.starts_with(root.join("third_party"));
        let in_core = !core.as_os_str().is_empty() && dir.canonicalize().is_ok_and(|d| d.starts_with(&core));
        let own = (source.is_empty() && (in_root || in_core))
            || source.starts_with("git+https://github.com/Lightair-Project/");
        if own {
            if let Some((_, label)) = OWN_WITH_NOTICES.iter().find(|(k, _)| *k == name) {
                let files = licence_files(&dir);
                if !files.is_empty() {
                    let mut text = files.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(SEPARATOR);
                    // a notice naming the Apache licence whose text sits elsewhere in the crate
                    if text.contains("Apache") && !text.contains("TERMS AND CONDITIONS") {
                        text.push_str(SEPARATOR);
                        text.push_str(&stock("Apache-2.0.txt")?);
                    }
                    own_notices.push((name.to_string(), label.to_string(), text));
                }
            }
            continue;
        }
        count += 1;
        let licence = p["license"].as_str().unwrap_or("(no licence field)");
        let line = format!("{name} {version} ({licence})");
        let files = licence_files(&dir);
        if files.is_empty() {
            let authors: Vec<&str> = p["authors"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).collect();
            without.push(if authors.is_empty() { line } else { format!("{line}, by {}", authors.join(", ")) });
            continue;
        }
        for (_, text) in files {
            by_text.entry(text).or_default().push(line.clone());
        }
    }
    let mut text = format!(
        "The {count} third-party Rust crates compiled into Lightair, each with its licence. Crates that share a\n\
         licence text are listed together above it.\n"
    );
    let mut groups: Vec<(Vec<String>, String)> = by_text
        .into_iter()
        .map(|(t, mut c)| {
            c.sort();
            c.dedup();
            (c, t)
        })
        .collect();
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    for (crates, licence) in groups {
        text.push_str(SEPARATOR);
        text.push_str(&crates.join("\n"));
        text.push_str("\n\n");
        text.push_str(licence.trim_end());
        text.push('\n');
    }
    if !without.is_empty() {
        without.sort();
        text.push_str(SEPARATOR);
        text.push_str(
            "These crates ship no licence file of their own; each is under the licence named (the standard\n\
             texts follow: the Apache License 2.0 and the MIT licence, whose copyright line is the crate's\n\
             authors):\n\n",
        );
        text.push_str(&without.join("\n"));
        text.push_str(SEPARATOR);
        text.push_str(&stock("Apache-2.0.txt")?);
        text.push_str(SEPARATOR);
        text.push_str(MIT);
    }
    Ok(Crates { text, own_notices })
}

const MIT: &str = "MIT License\n\nCopyright (c) the crate's authors\n\n\
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and\n\
associated documentation files (the \"Software\"), to deal in the Software without restriction,\n\
including without limitation the rights to use, copy, modify, merge, publish, distribute,\n\
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is\n\
furnished to do so, subject to the following conditions:\n\n\
The above copyright notice and this permission notice shall be included in all copies or\n\
substantial portions of the Software.\n\n\
THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT\n\
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND\n\
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES\n\
OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN\n\
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.\n";

// ---- the tools and their libraries ----

/// The bundle's command-line tools and the libraries in its Frameworks that came from Homebrew:
/// each formula's version, licence, home page and licence files. Also the copyleft ones, for the
/// source offer.
fn homebrew_parts(contents: &Path) -> anyhow::Result<Option<(String, Vec<String>)>> {
    let mut files: Vec<String> = ["ffmpeg", "ffprobe", "whisper-cli"]
        .iter()
        .filter(|t| contents.join("MacOS").join(t).exists())
        .map(|t| format!("bin/{t}"))
        .collect();
    for e in std::fs::read_dir(contents.join("Frameworks")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".dylib") && name != "liblightair-tracker.dylib" {
            files.push(format!("lib/{name}"));
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    let prefix = String::from_utf8(Command::new("brew").arg("--prefix").output()?.stdout)?.trim().to_string();
    let cellar = Path::new(&prefix).join("Cellar");
    // formula -> (version, the bundle's files from it)
    let mut kegs: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for formula in std::fs::read_dir(&cellar)?.flatten() {
        for version in std::fs::read_dir(formula.path()).into_iter().flatten().flatten() {
            for f in &files {
                if version.path().join(f).exists() {
                    let e = kegs
                        .entry(formula.file_name().to_string_lossy().into_owned())
                        .or_insert_with(|| (version.file_name().to_string_lossy().into_owned(), Vec::new()));
                    e.1.push(f.rsplit('/').next().unwrap_or(f).to_string());
                }
            }
        }
    }
    let found: BTreeSet<&str> = kegs.values().flat_map(|(_, f)| f.iter().map(String::as_str)).collect();
    let missing: Vec<&String> = files.iter().filter(|f| !found.contains(f.rsplit('/').next().unwrap_or(f))).collect();
    anyhow::ensure!(missing.is_empty(), "bundled files from no Homebrew formula: {missing:?}");
    let info = Command::new("brew").args(["info", "--json=v2"]).args(kegs.keys()).output()?;
    let info: serde_json::Value = serde_json::from_slice(&info.stdout)?;
    let about: HashMap<&str, (&str, &str)> = info["formulae"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            Some((f["name"].as_str()?, (f["license"].as_str().unwrap_or("?"), f["homepage"].as_str().unwrap_or(""))))
        })
        .collect();
    let mut text = String::from(
        "Lightair runs FFmpeg (exports and sound tools) and whisper.cpp (transcription) as separate\n\
         programs, inside the app with the libraries they use. They are Homebrew's builds, unmodified;\n\
         each is listed with its version, licence, home page and licence files.\n",
    );
    let mut copyleft = Vec::new();
    for (formula, (version, from)) in &kegs {
        let (licence, home) = about.get(formula.as_str()).copied().unwrap_or(("?", ""));
        let keg = cellar.join(formula).join(version);
        text.push_str(SEPARATOR);
        text.push_str(&format!("{formula} {version} ({licence}), {home}\nIn Lightair: {}\n", from.join(", ")));
        for (name, body) in licence_files(&keg) {
            text.push_str(&format!("\n--- {name} ---\n\n{}\n", body.trim_end()));
        }
        if licence.contains("GPL") {
            let base = version.split('_').next().unwrap_or(version);
            copyleft.push(format!(
                "- {formula} {base} ({licence}): source from {home}; built with Homebrew's formula\n  \
                 (https://github.com/Homebrew/homebrew-core, Formula/{}/{formula}.rb, as of that version).",
                formula.chars().next().unwrap_or('_')
            ));
        }
    }
    Ok(Some((text, copyleft)))
}

// ---- PiAir ----

fn piair() -> anyhow::Result<(String, String, Vec<String>)> {
    let checkout = root().join("../piair");
    let rev = git_rev(&checkout).unwrap_or_else(|| "an unknown commit".into());
    let mut text = format!(
        "PiAir, Lightair's AI co-host, is a separate program (MacOS/piair) built from\n\
         https://github.com/Lightair-Project/piair at {rev}, under the MIT licence. It is compiled with Bun,\n\
         which it carries, and bundles the npm packages listed after Bun's licence.{SEPARATOR}{}",
        std::fs::read_to_string(checkout.join("LICENSE")).context("../piair/LICENSE")?
    );
    let bun = String::from_utf8(Command::new("bun").arg("--version").output()?.stdout)?.trim().to_string();
    let bun_licence = stock(&format!("bun-{bun}-LICENSE.md")).with_context(|| {
        format!("Bun is {bun}: fetch its licence into xtask/licences/bun-{bun}-LICENSE.md (oven-sh/bun, tag bun-v{bun}, LICENSE.md)")
    })?;
    text.push_str(SEPARATOR);
    text.push_str(&format!("Bun {bun}:\n\n{bun_licence}"));
    // the packages it bundles: everything installed but its development tools
    let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(checkout.join("package.json"))?)?;
    let dev: BTreeSet<String> =
        manifest["devDependencies"].as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect();
    let modules = checkout.join("node_modules");
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(&modules).context("../piair/node_modules (bun install there)")?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if name.starts_with('@') {
            for s in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                dirs.push((format!("{name}/{}", s.file_name().to_string_lossy()), s.path()));
            }
        } else {
            dirs.push((name, e.path()));
        }
    }
    dirs.sort();
    let mut without: Vec<String> = Vec::new();
    let mut copyleft: Vec<String> = Vec::new();
    for (name, dir) in dirs {
        if dev.contains(&name) || name.starts_with("@types/") || name == "undici-types" || name == "bun-types" {
            continue;
        }
        let Ok(pj) = std::fs::read_to_string(dir.join("package.json")) else { continue };
        let pj: serde_json::Value = serde_json::from_str(&pj).unwrap_or_default();
        let version = pj["version"].as_str().unwrap_or("");
        let licence = pj["license"].as_str().unwrap_or("(none given)");
        if licence.contains("MPL") {
            let repo = pj["repository"]["url"]
                .as_str()
                .or(pj["repository"].as_str())
                .or(pj["homepage"].as_str())
                .unwrap_or("its npm page");
            copyleft.push(format!("- {name} {version} ({licence}), inside PiAir: source at {repo}"));
        }
        let files = licence_files(&dir);
        if files.is_empty() {
            without.push(format!("{name} {version} ({licence})"));
            continue;
        }
        text.push_str(SEPARATOR);
        text.push_str(&format!("{name} {version} ({licence})\n"));
        for (file, body) in files {
            text.push_str(&format!("\n--- {file} ---\n\n{}\n", body.trim_end()));
        }
    }
    if !without.is_empty() {
        text.push_str(SEPARATOR);
        text.push_str(
            "These packages ship no licence file of their own; each is under the licence named (the standard\n\
             texts follow: the Apache License 2.0, the MIT licence, whose copyright line is the package's\n\
             authors, and the Mozilla Public License 2.0):\n\n",
        );
        text.push_str(&without.join("\n"));
        text.push_str(SEPARATOR);
        text.push_str(&stock("Apache-2.0.txt")?);
        text.push_str(SEPARATOR);
        text.push_str(&MIT.replace("the crate's authors", "the package's authors"));
        text.push_str(SEPARATOR);
        text.push_str(&stock("MPL-2.0.txt")?);
    }
    Ok((text, rev, copyleft))
}

// ---- source ----

fn git_rev(dir: &Path) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(["rev-parse", "HEAD"]).output().ok()?;
    let rev = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if rev.is_empty() {
        return None;
    }
    let dirty =
        Command::new("git").arg("-C").arg(dir).args(["status", "--porcelain", "--untracked-files=no"]).output().ok()?;
    Some(if dirty.stdout.is_empty() { rev } else { format!("{rev} (with local changes)") })
}

/// lightair-core's commit the build used: the pin in Cargo.lock, or the local checkout when linked.
fn core_rev() -> String {
    let root = root();
    if root.join(".cargo/core-link.toml").exists() {
        let local = git_rev(&root.join("../lightair-core")).unwrap_or_else(|| "an unknown commit".into());
        return format!("{local} (a local checkout)");
    }
    std::fs::read_to_string(root.join("Cargo.lock"))
        .ok()
        .and_then(|lock| {
            lock.lines()
                .find(|l| l.contains("git+https://github.com/Lightair-Project/lightair-core"))
                .and_then(|l| l.rsplit('#').next().map(|r| r.trim_end_matches('"').to_string()))
        })
        .unwrap_or_else(|| "an unknown commit".into())
}

fn source_text(copyleft: &[String]) -> anyhow::Result<String> {
    let app = git_rev(&root()).unwrap_or_else(|| "an unknown commit".into());
    let mut text = format!(
        "Lightair's complete source is public:\n\n\
         - Lightair: https://github.com/Lightair-Project/lightair at {app}\n\
         - lightair-core: https://github.com/Lightair-Project/lightair-core at {}\n\n\
         How to build it is in the Lightair repository (README, `cargo xtask dist`).\n",
        core_rev()
    );
    if !copyleft.is_empty() {
        text.push_str(
            "\nThese parts of the app are under copyleft licences; where their source is, and how they were\nbuilt:\n\n",
        );
        text.push_str(&copyleft.join("\n"));
        text.push_str(
            "\n\nWritten offer: for at least three years from when you received this copy of Lightair, and for as\n\
             long as the Lightair project offers spare parts or support for this version, we will give\n\
             anyone who asks, for no more than the cost of providing it, a complete machine-readable copy of\n\
             the corresponding source of these parts, as included in this build. Ask at\n\
             https://github.com/Lightair-Project/lightair/issues.\n",
        );
    }
    Ok(text)
}
