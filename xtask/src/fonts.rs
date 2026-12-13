//! `cargo xtask fonts`: the fonts every Lightair app ships (lightair-core's docs/fonts.md §3),
//! downloaded at the pinned catalogue's commit, each checked against the catalogue, into
//! `target/fonts/bundled` with `bundled.json` and the catalogue beside them. `bundle` and `dist`
//! copy that folder into the app (`Resources/fonts` on macOS, `fonts` beside lightair.exe on
//! Windows), and a development run reads it where it is. Files already there and correct aren't
//! downloaded again.

use std::path::{Path, PathBuf};
use std::process::Command;

use lightair_fonts::bundled::{self, BundledFamily, Manifest};
use lightair_fonts::{Blob, Catalog, catalog};

const CATALOG_FILE: &str = "fonts-catalog.json";

/// Where the bundle is made.
pub fn dest() -> PathBuf {
    crate::root().join("target/fonts/bundled")
}

/// The catalogue in the pinned lightair-fonts crate.
fn catalog_path() -> anyhow::Result<PathBuf> {
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1"])
        .current_dir(crate::root())
        .output()?;
    anyhow::ensure!(out.status.success(), "cargo metadata: {}", String::from_utf8_lossy(&out.stderr));
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let manifest = meta["packages"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["name"] == "lightair-fonts"))
        .and_then(|p| p["manifest_path"].as_str())
        .ok_or_else(|| anyhow::anyhow!("lightair-fonts isn't in the dependency graph"))?;
    Ok(Path::new(manifest).parent().unwrap().join("catalog").join(CATALOG_FILE))
}

fn fetch(url: &str) -> anyhow::Result<Vec<u8>> {
    let out = Command::new("curl").args(["-sfL", "--retry", "2", url]).output()?;
    anyhow::ensure!(out.status.success(), "curl exited with {}", out.status);
    Ok(out.stdout)
}

fn file_name(blob: &Blob) -> String {
    Path::new(&blob.path).file_name().unwrap().to_string_lossy().into_owned()
}

/// Whether the bundle is there, complete, for the pinned catalogue.
fn is_current() -> bool {
    let dest = dest();
    let (Ok(m), Ok(c)) = (Manifest::read(&dest), catalog_path()) else { return false };
    std::fs::read(dest.join(CATALOG_FILE)).ok() == std::fs::read(c).ok()
        && m.font_paths(&dest).iter().all(|p| p.exists())
}

/// Makes the bundle unless it's already there (what `bundle` and `dist` call).
pub fn ensure() -> anyhow::Result<PathBuf> {
    if !is_current() {
        make()?;
    }
    Ok(dest())
}

/// Downloads what's missing or wrong, then writes the manifest and the catalogue beside them.
pub fn make() -> anyhow::Result<()> {
    let source = catalog_path()?;
    let catalog = Catalog::from_json(&std::fs::read_to_string(&source)?).map_err(|e| anyhow::anyhow!("{e}"))?;
    let dest = dest();
    std::fs::create_dir_all(&dest)?;
    let mut manifest = Manifest { commit: catalog.source.commit.clone(), families: Vec::new() };
    let mut total = 0u64;
    for name in bundled::FAMILIES {
        let family = catalog.family(name).ok_or_else(|| anyhow::anyhow!("{name} isn't in the catalogue"))?;
        let folder = family.dir.rsplit('/').next().unwrap().to_string();
        std::fs::create_dir_all(dest.join(&folder))?;
        let mut blobs: Vec<&Blob> = bundled::files_to_bundle(family).into_iter().map(|f| &f.blob).collect();
        blobs.extend(family.licence_file.iter());
        let mut files = Vec::new();
        for blob in blobs {
            let rel = format!("{folder}/{}", file_name(blob));
            let path = dest.join(&rel);
            let good = |b: &[u8]| catalog::verify(blob, b, true).is_ok() || catalog::verify(blob, b, false).is_ok();
            let bytes = match std::fs::read(&path).ok().filter(|b| good(b)) {
                Some(b) => b,
                None => {
                    let mut got = None;
                    for (i, url) in catalog.urls(blob).into_iter().enumerate() {
                        match fetch(&url) {
                            Ok(b) if catalog::verify(blob, &b, i < 2).is_ok() => {
                                got = Some(b);
                                break;
                            }
                            Ok(_) => eprintln!("{url}: bytes don't match the catalogue"),
                            Err(e) => eprintln!("{url}: {e}"),
                        }
                    }
                    let b = got.ok_or_else(|| anyhow::anyhow!("couldn't download {}", blob.path))?;
                    std::fs::write(&path, &b)?;
                    b
                }
            };
            if Some(blob) != family.licence_file.as_ref() {
                total += bytes.len() as u64;
                files.push(rel);
            }
        }
        manifest.families.push(BundledFamily {
            name: family.name.clone(),
            licence: family.licence,
            files,
            licence_file: family.licence_file.as_ref().map(|l| format!("{folder}/{}", file_name(l))),
        });
    }
    std::fs::write(dest.join("bundled.json"), serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::copy(&source, dest.join(CATALOG_FILE))?;
    eprintln!("{} families, {:.1} MB, in {}", manifest.families.len(), total as f64 / 1e6, dest.display());
    Ok(())
}
