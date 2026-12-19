//! The fonts Lightair bundles, for pages: an `@font-face` for every file of every bundled family
//! (`bundled.json`, lightair-fonts' manifest), so `font-family: "Inter"` works in a composition
//! offline and the same on every machine.

use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::OnceLock;

static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Uses the bundled fonts in `folder` (a folder with `bundled.json`) instead of the app's own
/// (before the first page loads).
pub fn set_folder(folder: PathBuf) {
    *FOLDER.lock() = Some(folder);
}

/// The bundled fonts' folder: the one set, else the app's (`Resources/fonts` in Lightair.app,
/// `fonts` beside the executable, or `target/fonts/bundled` in a checkout).
pub fn folder() -> Option<PathBuf> {
    if let Some(f) = FOLDER.lock().clone() {
        return Some(f);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join("../Resources/fonts"),
        dir.join("fonts"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fonts/bundled"),
    ]
    .into_iter()
    .find(|f| f.join("bundled.json").is_file())
}

/// The style sheet (made once).
pub fn css() -> &'static str {
    static CSS: OnceLock<String> = OnceLock::new();
    CSS.get_or_init(|| {
        let Some(folder) = folder() else {
            tracing::warn!("no bundled fonts here: compositions get the system's");
            return String::new();
        };
        let Ok(manifest) = lightair_fonts::bundled::Manifest::read(&folder) else {
            tracing::warn!(folder = %folder.display(), "the bundled fonts' list doesn't read");
            return String::new();
        };
        let mut out = String::new();
        for family in &manifest.families {
            for file in &family.files {
                let Ok(bytes) = std::fs::read(folder.join(file)) else { continue };
                let Ok(face) = ttf_parser::Face::parse(&bytes, 0) else { continue };
                let weight = face
                    .variation_axes()
                    .into_iter()
                    .find(|a| a.tag == ttf_parser::Tag::from_bytes(b"wght"))
                    .map(|a| format!("{} {}", a.min_value.round(), a.max_value.round()))
                    .unwrap_or_else(|| face.weight().to_number().to_string());
                let style = if face.is_italic() || face.is_oblique() { "italic" } else { "normal" };
                let url = file.split('/').map(crate::server::percent_encode).collect::<Vec<_>>().join("/");
                let format = if file.ends_with(".otf") { "opentype" } else { "truetype" };
                out.push_str(&format!(
                    "@font-face{{font-family:\"{}\";src:url(\"fonts/{url}\") format(\"{format}\");font-weight:{weight};font-style:{style};font-display:block}}\n",
                    family.name.replace('"', "")
                ));
            }
        }
        out
    })
}
