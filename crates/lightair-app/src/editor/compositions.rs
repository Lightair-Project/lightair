//! Web compositions in the Editor: HTML pages that are clips (HyperFrames' format, with
//! Lightair's additions). A composition is a folder with an `index.html`; its facts (size, frame
//! rate, length, variables, its own sound, a hash of its files) are read here into a medium, and
//! its pictures come from Lightair's Chromium (`lightair_compose`) while it plays or exports.
//!
//! Blocks are compositions Lightair ships (`Resources/blocks/<kind>/<id>/`, the repo's
//! `assets/blocks` in a development build): adding one copies its folder into the workspace's
//! `compositions/`, so it's the project's to edit.

use std::path::{Path, PathBuf};

use lightair_compose::composition as comp;
use lightair_model::Id;
use lightair_render::sequence::{CompositionInfo, InnerAudio, Media, MediaKind, Variable, VariableKind};

/// Whether `path` is a composition: a folder with an `index.html`, or an `.html` file.
pub fn is_composition(path: &Path) -> bool {
    if path.is_dir() {
        return path.join("index.html").is_file();
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// The composition at `path` (a folder or its HTML file) as a medium.
pub fn media_of(path: &Path) -> Result<Media, String> {
    // a widget from a raw take: its page isn't written as a composition, its data says what it is
    if let Some(m) = Media::recorded_widget(if path.is_file() { path.parent().unwrap_or(path) } else { path }) {
        return Ok(m);
    }
    let c = comp::open(path).map_err(|e| e.to_string())?;
    let folder = c.index.parent().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf());
    let index = c.index.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "index.html".into());
    let hash = comp::hash(&folder).map_err(|e| e.to_string())?;
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Composition".into());
    Ok(Media {
        id: Id::new(),
        name: title_of(&c).unwrap_or(name),
        kind: MediaKind::Composition,
        path: folder,
        duration_ms: (c.duration_s * 1000.0).round().max(1.0) as u64,
        width: c.width,
        height: c.height,
        audio: Vec::new(),
        studio_take: None,
        item: None,
        look: None,
        transcript: None,
        tracks: Vec::new(),
        zooms: None,
        screen: None,
        bin: None,
        tags: vec!["composition".into()],
        composition: Some(CompositionInfo {
            index,
            fps: c.fps,
            variables: c.variables.iter().map(variable_of).collect(),
            audio: c.audio.iter().map(audio_of).collect(),
            hash,
            bakes: Vec::new(),
        }),
        extra: Default::default(),
    })
}

/// `m` read again from its folder (after its files changed): its facts and hash anew; its id,
/// name, bin, tags and bake kept (a bake whose key no longer matches is simply not played).
pub fn reread(m: &Media) -> Result<Media, String> {
    let index = m.composition.as_ref().map(|c| m.path.join(&c.index)).unwrap_or_else(|| m.path.clone());
    let mut fresh = media_of(&index)?;
    fresh.id = m.id;
    fresh.name = m.name.clone();
    fresh.bin = m.bin.clone();
    fresh.tags = m.tags.clone();
    fresh.item = m.item;
    if let (Some(new), Some(old)) = (fresh.composition.as_mut(), m.composition.as_ref()) {
        new.bakes = old.bakes.clone();
    }
    Ok(fresh)
}

/// The page's `<title>`, when it has one worth showing.
fn title_of(c: &comp::Composition) -> Option<String> {
    let html = std::fs::read_to_string(&c.index).ok()?;
    let start = html.find("<title>")? + 7;
    let end = html[start..].find("</title>")? + start;
    let t = html[start..end].trim();
    (!t.is_empty() && t.len() < 80).then(|| t.to_string())
}

/// A declared variable as the model keeps it. HyperFrames' kinds map onto Lightair's: `string`
/// and `font` are text, `enum` and `select` a choice, `boolean` a toggle, `image`/`video`/`audio`
/// a medium.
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

fn audio_of(a: &comp::AudioElement) -> InnerAudio {
    InnerAudio {
        path: a.path.clone(),
        start_s: a.start_s,
        duration_s: a.duration_s,
        media_start_s: a.media_start_s,
        rate: a.rate,
        volume: a.volume,
        fade_in_s: a.fade_in_s,
        fade_out_s: a.fade_out_s,
        looped: a.looped,
    }
}

// ------------------------------------------------------------ blocks

/// A block Lightair ships (`block.json` beside its `index.html`).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Block {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default = "full_hd")]
    pub size: (u32, u32),
    #[serde(default)]
    pub poster_s: f64,
    /// Its folder (not in the file: where it was found).
    #[serde(skip_deserializing, default)]
    pub folder: PathBuf,
}

fn full_hd() -> (u32, u32) {
    (1920, 1080)
}

/// Where the blocks are: inside the app (`Contents/Resources/blocks`), else beside the source in
/// a development build (`assets/blocks`).
pub fn blocks_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.parent()?.join(if cfg!(target_os = "macos") { "../Resources/blocks" } else { "blocks" });
    if bundled.is_dir() {
        return bundled.canonicalize().ok();
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/blocks");
    dev.is_dir().then(|| dev.canonicalize().ok()).flatten()
}

/// Every block, by kind then name.
pub fn blocks() -> Vec<Block> {
    static CACHE: std::sync::OnceLock<Vec<Block>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let Some(root) = blocks_dir() else { return Vec::new() };
            let mut out = Vec::new();
            for kind in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                for block in std::fs::read_dir(kind.path()).into_iter().flatten().flatten() {
                    let folder = block.path();
                    let Ok(bytes) = std::fs::read(folder.join("block.json")) else { continue };
                    let Ok(mut b) = serde_json::from_slice::<Block>(&bytes) else {
                        tracing::warn!(folder = %folder.display(), "a block's block.json doesn't read");
                        continue;
                    };
                    if folder.join("index.html").is_file() {
                        b.folder = folder;
                        out.push(b);
                    }
                }
            }
            out.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
            out
        })
        .clone()
}

/// The block called `id` (its id, or its name, any case), or an installed composition (its
/// folder's path is its id).
pub fn block(id: &str) -> Option<Block> {
    blocks()
        .into_iter()
        .find(|b| b.id == id || b.name.eq_ignore_ascii_case(id))
        .or_else(|| INSTALLED.lock().unwrap().iter().find(|b| b.id == id).cloned())
}

/// The installed compositions found last ([`installed`]).
static INSTALLED: std::sync::Mutex<Vec<Block>> = std::sync::Mutex::new(Vec::new());

/// The person's own compositions, to use again in any project (the Blocks panel's Installed):
/// those in the workspace's `compositions/` and those its projects took from other folders,
/// leaving out blocks copied in and not changed since; one of each (copies of one composition
/// are one), by name. Reads the folders and the workspace's projects: call it off the window's
/// thread.
pub fn installed(workspace: &Path) -> Vec<Block> {
    use std::hash::{Hash, Hasher};
    let page_hash = |folder: &Path| {
        std::fs::read(folder.join("index.html")).ok().map(|bytes| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut h);
            h.finish()
        })
    };
    // a block copied in keeps the block's page byte for byte until it's changed
    let pristine: std::collections::HashSet<u64> = blocks().iter().filter_map(|b| page_hash(&b.folder)).collect();
    let mut folders: Vec<PathBuf> = std::fs::read_dir(workspace.join("compositions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("index.html").is_file())
        .collect();
    let root = workspace.join("compositions");
    for info in lightair_render::sequence::Project::list(workspace) {
        let Ok(p) = lightair_render::sequence::Project::load(workspace, info.id) else { continue };
        for m in p.media.iter().filter(|m| m.kind == MediaKind::Composition) {
            if !m.path.starts_with(&root) && m.path.is_dir() && !folders.contains(&m.path) {
                folders.push(m.path.clone());
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for folder in folders {
        if page_hash(&folder).is_some_and(|h| pristine.contains(&h)) {
            continue;
        }
        let Ok(m) = media_of(&folder) else { continue };
        let hash = m.composition.as_ref().map(|c| c.hash.clone()).unwrap_or_default();
        if !seen.insert(hash) {
            continue;
        }
        out.push(Block {
            id: folder.to_string_lossy().into_owned(),
            name: m.name.clone(),
            kind: "installed".into(),
            tags: Vec::new(),
            duration_s: m.duration_ms as f64 / 1000.0,
            size: (m.width, m.height),
            poster_s: 0.0,
            folder,
        });
    }
    out.sort_by_key(|b| b.name.to_lowercase());
    *INSTALLED.lock().unwrap() = out.clone();
    out
}

/// A copy of `source` (a folder) in the workspace's `compositions/`, named after `name`; its
/// folder. Each copy is the project's own to edit.
pub fn copy_into_workspace(source: &Path, workspace_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let root = workspace_dir.join("compositions");
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let slug: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let slug = slug.trim_matches('-').to_string();
    let slug = if slug.is_empty() { "composition".to_string() } else { slug };
    let mut dest = root.join(&slug);
    let mut n = 2;
    while dest.exists() {
        dest = root.join(format!("{slug}-{n}"));
        n += 1;
    }
    copy_dir(source, &dest).map_err(|e| e.to_string())?;
    // the block's own description isn't part of the composition
    let _ = std::fs::remove_file(dest.join("block.json"));
    Ok(dest)
}

/// An empty composition (a title on a transparent page, one variable), at `size`, in the
/// workspace's `compositions/`: the start an agent or a person writes into.
pub fn new_empty(workspace_dir: &Path, name: &str, size: (u32, u32), fps: (u32, u32)) -> Result<PathBuf, String> {
    let tmp = std::env::temp_dir().join(format!("lightair-new-composition-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let fps = if fps.1 == 1 { fps.0.to_string() } else { format!("{}/{}", fps.0, fps.1) };
    let html = format!(
        r##"<!doctype html>
<html data-composition-variables='[{{"id":"title","type":"string","label":"Title","default":"{name}"}}]'>
<head>
<meta charset="utf-8">
<title>{name}</title>
<style>
  html, body {{ margin: 0; width: 100%; height: 100%; background: transparent; overflow: hidden; }}
  #root {{ position: relative; width: {w}px; height: {h}px; font-family: "Inter", sans-serif; }}
  #title {{ position: absolute; left: 8%; bottom: 12%; color: #fff; font-size: 96px; font-weight: 700;
           animation: rise 600ms cubic-bezier(.2,.8,.2,1) both; }}
  @keyframes rise {{ from {{ opacity: 0; transform: translateY(40px); }} to {{ opacity: 1; transform: none; }} }}
</style>
</head>
<body>
<div id="root" data-composition-id="main" data-width="{w}" data-height="{h}" data-fps="{fps}" data-duration="5">
  <div id="title" class="clip" data-start="0" data-duration="5" data-track-index="0" data-var-text="title">{name}</div>
</div>
</body>
</html>
"##,
        w = size.0,
        h = size.1,
    );
    std::fs::write(tmp.join("index.html"), html).map_err(|e| e.to_string())?;
    let out = copy_into_workspace(&tmp, workspace_dir, name);
    let _ = std::fs::remove_dir_all(&tmp);
    out
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Lint problems of a composition medium, as the API returns them.
pub fn lint(m: &Media) -> Vec<serde_json::Value> {
    // (a recorded widget's page isn't written as one)
    if m.is_recorded_widget() {
        return Vec::new();
    }
    let index = m.composition.as_ref().map(|c| m.path.join(&c.index)).unwrap_or_else(|| m.path.clone());
    comp::lint_path(&index)
        .map(|ps| ps.into_iter().map(|p| serde_json::to_value(p).unwrap_or_default()).collect())
        .unwrap_or_else(|e| {
            vec![serde_json::json!({ "severity": "error", "rule": "unreadable", "message": e.to_string(), "line": 0 })]
        })
}

/// Lint problems of the composition file at `index`, as the API returns them.
pub fn comp_lint_path(index: &Path) -> Vec<serde_json::Value> {
    comp::lint_path(index)
        .map(|ps| ps.into_iter().map(|p| serde_json::to_value(p).unwrap_or_default()).collect())
        .unwrap_or_else(|e| {
            vec![serde_json::json!({ "severity": "error", "rule": "unreadable", "message": e.to_string(), "line": 0 })]
        })
}

// ------------------------------------------------------------ pictures and watching

static SOURCE: std::sync::OnceLock<Option<std::sync::Arc<lightair_compose::CompositionSource>>> =
    std::sync::OnceLock::new();

/// Lightair's Chromium as compositions' picture source (made the first time it's asked for);
/// `None` where Chromium isn't bundled.
pub fn chromium() -> Option<std::sync::Arc<lightair_compose::CompositionSource>> {
    SOURCE
        .get_or_init(|| {
            lightair_web::available().then(|| std::sync::Arc::new(lightair_compose::CompositionSource::new()))
        })
        .clone()
}

/// Where compositions' pictures come from: Lightair's Chromium (made the first time it's asked
/// for). `None` where Chromium isn't bundled: composition clips then show their bake, else a
/// placeholder card.
pub fn source() -> Option<std::sync::Arc<dyn lightair_render::FrameSource>> {
    chromium().map(|s| s as std::sync::Arc<dyn lightair_render::FrameSource>)
}

/// The player's source: Chromium's, saying when the player starts waiting for a composition
/// frame that isn't in the frame cache, and when it has it (the canvas's "Rendering…" line).
pub(super) fn player_source(
    tx: std::sync::mpsc::Sender<super::Done>,
) -> Option<std::sync::Arc<dyn lightair_render::FrameSource>> {
    struct Player {
        inner: std::sync::Arc<lightair_compose::CompositionSource>,
        tx: std::sync::Mutex<std::sync::mpsc::Sender<super::Done>>,
    }
    impl lightair_render::FrameSource for Player {
        fn frame(&self, req: &lightair_render::FrameRequest<'_>) -> Option<std::sync::Arc<[u8]>> {
            if !req.preview || self.inner.cached(req) {
                return self.inner.frame(req);
            }
            let say = |d| {
                let _ = self.tx.lock().unwrap().send(d);
            };
            say(super::Done::Rendering(Some(req.media.id)));
            let out = self.inner.frame(req);
            say(super::Done::Rendering(None));
            out
        }
    }
    let inner = chromium()?;
    Some(std::sync::Arc::new(Player { inner, tx: std::sync::Mutex::new(tx) }))
}

/// The composition folders being watched, and what their files looked like last.
static WATCHED: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());

/// Watches `folder`: when its files change, the Editor reads it again and draws it anew.
pub fn watch(folder: &Path) {
    let mut w = WATCHED.lock().unwrap();
    if !w.iter().any(|(f, _)| f == folder) {
        w.push((folder.to_path_buf(), stamp(folder)));
    }
}

/// Starts the watcher (once): each folder's files looked at twice a second, a change sent to
/// `tx`; every 5 s, a `BakeTick`.
pub(super) fn start_watcher(tx: std::sync::mpsc::Sender<super::Done>) {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    std::thread::Builder::new()
        .name("composition-watch".into())
        .spawn(move || {
            for tick in 0u64.. {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if tick % 10 == 9 && tx.send(super::Done::BakeTick).is_err() {
                    return;
                }
                let folders: Vec<(PathBuf, u64)> = WATCHED.lock().unwrap().clone();
                for (folder, before) in folders {
                    let now = stamp(&folder);
                    if now != before {
                        if let Some(e) = WATCHED.lock().unwrap().iter_mut().find(|(f, _)| *f == folder) {
                            e.1 = now;
                        }
                        if tx.send(super::Done::CompositionChanged(folder)).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .ok();
}

/// What a folder's files look like: their names, sizes and times, in one number.
fn stamp(folder: &Path) -> u64 {
    fn walk(dir: &Path, h: &mut u64) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            for b in name.to_string_lossy().bytes() {
                *h = (*h ^ b as u64).wrapping_mul(0x100000001b3);
            }
            if meta.is_dir() {
                walk(&e.path(), h);
            } else {
                let t = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as u64);
                *h = (*h ^ meta.len()).wrapping_mul(0x100000001b3);
                *h = (*h ^ t).wrapping_mul(0x100000001b3);
            }
        }
    }
    let mut h = 0xcbf29ce484222325;
    walk(folder, &mut h);
    h
}

impl super::EditSession {
    /// A composition's folder changed: each medium made from it read again, drawn anew.
    pub(super) fn composition_changed(&mut self, folder: &Path, cx: &mut gpui_kit::Context<Self>) {
        let ids: Vec<Id> = self
            .project
            .as_ref()
            .map(|p| {
                p.media.iter().filter(|m| m.kind == MediaKind::Composition && m.path == folder).map(|m| m.id).collect()
            })
            .unwrap_or_default();
        for id in ids {
            if let Err(e) = self.reload_composition(id, cx) {
                self.note = Some(format!("The composition couldn’t be read: {e}").into());
                cx.notify();
            }
        }
    }

    /// The composition medium `id` read again from its folder: its size, length, variables,
    /// sound and hash anew (one undo step), its frames drawn again.
    pub(super) fn reload_composition(&mut self, id: Id, cx: &mut gpui_kit::Context<Self>) -> Result<(), String> {
        let m = self.project.as_ref().and_then(|p| p.media(id)).cloned().ok_or("no such medium")?;
        let fresh = reread(&m)?;
        lightair_compose::forget(&m.path);
        if fresh != m {
            self.change_project(
                |p| {
                    if let Some(slot) = p.media.iter_mut().find(|x| x.id == id) {
                        *slot = fresh;
                    }
                },
                cx,
            );
        }
        self.restart_renderer(cx);
        Ok(())
    }

    /// A composition's page was changed here (`edit`: its text before and after, already
    /// written): its medium read again, both one undo step (undo puts the text back).
    pub(super) fn file_edited(
        &mut self,
        id: Id,
        edit: super::FileEdit,
        cx: &mut gpui_kit::Context<Self>,
    ) -> Result<(), String> {
        let m = self.project.as_ref().and_then(|p| p.media(id)).cloned().ok_or("no such medium")?;
        let before = self.version().ok_or("no project")?;
        let fresh = reread(&m);
        lightair_compose::forget(&m.path);
        if let (Ok(fresh), Some(p)) = (&fresh, self.project.as_mut())
            && let Some(slot) = p.media.iter_mut().find(|x| x.id == id)
        {
            *slot = fresh.clone();
        }
        self.model.step_with_file(before, edit);
        self.settle(cx);
        self.restart_renderer(cx);
        fresh.map(|_| ())
    }

    /// An undo or redo put back these files (compositions' pages): their compositions drawn
    /// anew from them (their media are already as they were).
    pub(super) fn files_restored(&mut self, files: &[PathBuf], cx: &mut gpui_kit::Context<Self>) {
        for f in files {
            if let Some(folder) = f.parent() {
                lightair_compose::forget(folder);
            }
        }
        let ids: Vec<Id> = self
            .project
            .as_ref()
            .map(|p| {
                p.media
                    .iter()
                    .filter(|m| m.kind == MediaKind::Composition && files.iter().any(|f| f.starts_with(&m.path)))
                    .map(|m| m.id)
                    .collect()
            })
            .unwrap_or_default();
        self.comp.inner_held.retain(|(m, _), _| !ids.contains(m));
        self.want_comp_facts();
        self.restart_renderer(cx);
    }

    /// A bake finished: kept with its medium (the phone plays it), or why not said.
    pub(super) fn baked(&mut self, id: Id, r: Result<(PathBuf, String), String>, cx: &mut gpui_kit::Context<Self>) {
        self.comp.baking.remove(&id);
        match &r {
            Ok(_) => {
                self.comp.bake_failed.remove(&id);
                // the "Baking …" line goes once nothing is baking
                if self.comp.baking.is_empty() && self.note.as_ref().is_some_and(|n| n.starts_with("Baking")) {
                    self.note = None;
                }
            }
            Err(e) => {
                self.comp.bake_failed.insert(id, e.clone());
            }
        }
        match r {
            Ok((path, key)) => {
                self.change_project(
                    |p| {
                        if let Some(c) = p.media.iter_mut().find(|m| m.id == id).and_then(|m| m.composition.as_mut()) {
                            c.keep_bake(lightair_render::sequence::Baked { path, key });
                        }
                    },
                    cx,
                );
            }
            Err(e) => self.note = Some(format!("The composition couldn’t be baked: {e}").into()),
        }
        cx.notify();
    }
}
