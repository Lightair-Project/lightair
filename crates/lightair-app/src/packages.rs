//! Lightair packages on this computer: the installed store (`<data dir>/Packages/`), what each
//! installed package's contents are and how the app uses them, which packages a show uses, and
//! the show's `packages.json` and `packages-lock.json`. The panel, installing and exporting are
//! in `shell/packages.rs` and `shell/package_export.rs`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use lightair_model::Workspace;
use lightair_packages::{
    Install, Installed, Kind, Limits, MANIFEST_FILE, Manifest, Package, PackageId, Project, Resolution, Source, Store,
    Tier,
};
use semver::Version;
use serde_json::Value;

/// The key a source's settings carry when its object came from a package whose files it doesn't
/// point at (a widget's code is copied into the show): `{"id": …, "version": …}`.
pub const MARK: &str = "lightair_package";

static STORE: OnceLock<Option<Store>> = OnceLock::new();

/// Bumped by every install and removal, so cached lists are read again.
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// The installed store, opened on first use (`None` if its folder can't be made).
pub fn store() -> Option<&'static Store> {
    STORE
        .get_or_init(|| match Store::open(&lightair_platform::paths::data_dir()) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!(%e, "couldn't open the packages folder");
                None
            }
        })
        .as_ref()
}

/// The store's generation: it changes whenever something is installed or removed.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Says that the store changed (an install or a removal).
pub fn changed() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Every installed version, sorted by id then version; read again after a change.
pub fn installed() -> Arc<Vec<Installed>> {
    static CACHE: Mutex<Option<(u64, Arc<Vec<Installed>>)>> = Mutex::new(None);
    let now = generation();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((g, list)) = cache.as_ref()
        && *g == now
    {
        return list.clone();
    }
    let list = Arc::new(
        store()
            .and_then(|s| s.list().map_err(|e| tracing::warn!(%e, "couldn't list packages")).ok())
            .unwrap_or_default(),
    );
    *cache = Some((now, list.clone()));
    list
}

/// The installed versions grouped by package, newest version first in each group, groups by
/// name.
pub fn by_package() -> Vec<Vec<Installed>> {
    (*groups()).clone()
}

/// [`by_package`], kept until something is installed or removed (for what draws).
pub fn groups() -> Arc<Vec<Vec<Installed>>> {
    /// The groups, and the generation they're for.
    type Kept = Option<(u64, Arc<Vec<Vec<Installed>>>)>;
    static CACHE: Mutex<Kept> = Mutex::new(None);
    let now = generation();
    if let Some((g, list)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *g == now
    {
        return list.clone();
    }
    let list = Arc::new(read_groups());
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, list.clone()));
    list
}

fn read_groups() -> Vec<Vec<Installed>> {
    let mut groups: BTreeMap<PackageId, Vec<Installed>> = BTreeMap::new();
    for i in installed().iter() {
        groups.entry(i.id().clone()).or_default().push(i.clone());
    }
    let mut out: Vec<Vec<Installed>> = groups
        .into_values()
        .map(|mut v| {
            v.sort_by(|a, b| b.version().cmp(a.version()));
            v
        })
        .collect();
    out.sort_by_key(|v| v[0].manifest.name.to_lowercase());
    out
}

/// Whether `path` is something to install as a package: a `.airpkg`, a `.lwidget`, or a folder
/// with a package manifest at its top.
pub fn is_package_path(path: &Path) -> bool {
    if path.is_dir() {
        return path.join(MANIFEST_FILE).is_file();
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    ext == lightair_packages::ARCHIVE_EXTENSION || ext == "lwidget"
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ------------------------------------------------------------ labels

/// "1.8 MB".
pub fn size(bytes: u64) -> String {
    crate::storage::bytes(bytes, false)
}

/// What this Lightair installs and runs: data, shaders, scripts (in their isolate,
/// `lightair-script`) and helpers (in their sandbox, `lightair-helpers`).
pub fn limits() -> Limits {
    Limits { max_tier: Tier::Native, ..Limits::default() }
}

/// Why this Lightair can't use a package, each a sentence (none: usable).
pub fn problems_of(m: &Manifest) -> Vec<String> {
    m.check_supported_up_to(Tier::Native).iter().map(|p| p.to_string()).collect()
}

/// What an installed package may do now: what it declares, minus what the user took back in the
/// Packages panel (`grants`). Helpers are started with these.
pub fn granted_permissions(i: &Installed) -> Vec<String> {
    let id = i.id().as_str();
    let optional = crate::grants::optional_granted(id);
    i.manifest
        .permissions
        .iter()
        .filter(|p| crate::grants::is_granted(id, p))
        .chain(i.manifest.optional_permissions.iter().filter(|p| optional.contains(*p)))
        .cloned()
        .collect()
}

/// What it declared and still holds, without the optional permissions it was given while running
/// (a change in these restarts a helper; optional ones are checked as it asks).
pub fn declared_granted(i: &Installed) -> Vec<String> {
    let id = i.id().as_str();
    i.manifest.permissions.iter().filter(|p| crate::grants::is_granted(id, p)).cloned().collect()
}

/// [`problems_of`] for an installed package.
pub fn problems(i: &Installed) -> Vec<String> {
    problems_of(&i.manifest)
}

/// Where a package came from, in a few words ("Neon Pack.airpkg", "Exported here").
pub fn source_label(source: &Source) -> String {
    match source {
        Source::File { name } | Source::Folder { name } | Source::Lwidget { name } => name.clone(),
        Source::Catalog { catalog, .. } if crate::catalogs::is_lightair(catalog) => "Lightair's catalog".into(),
        Source::Catalog { catalog, .. } => crate::catalogs::name_of(catalog).unwrap_or_else(|| "A catalog".into()),
        Source::Git { url, rev } => format!("{url} at {rev}"),
        Source::Exported => "Exported on a computer".into(),
        Source::Unknown => "Unknown source".into(),
    }
}

/// A kind as a noun with a capital ("Widget", "Effect preset").
pub fn kind_label(kind: &Kind) -> String {
    let one = kind.count(1);
    let noun = one.trim_start_matches("1 ");
    let mut c = noun.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn kind_icon(kind: &Kind) -> &'static str {
    match kind {
        Kind::Template => "layout-dashboard",
        Kind::Look => "sparkles",
        Kind::Transition => "arrow-right-left",
        Kind::Widget => "puzzle",
        Kind::Recipe => "zap",
        Kind::EffectPreset => "sliders-horizontal",
        Kind::Theme => "palette",
        Kind::Sound => "music",
        Kind::Font => "type",
        Kind::Lut => "swatch-book",
        Kind::Avatar => "person-standing",
        Kind::Media => "image",
        Kind::ShaderEffect | Kind::ShaderTransition | Kind::ShaderSource => "wand-sparkles",
        _ => "file",
    }
}

/// "neon-lower-third" as "Neon lower third".
fn pretty(name: &str) -> String {
    let spaced = name.replace(['-', '_'], " ");
    let mut c = spaced.trim().chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

// ------------------------------------------------------------ contents

/// How the app uses one content entry.
#[derive(Clone, Debug)]
pub enum Use {
    /// A widget's folder (its `index.html`, `style.css`, `main.js`, `fields.json`): added from
    /// Add Object › Widgets or the panel.
    Widget(PathBuf),
    /// A template's `scene.json`: added as a new scene.
    Scene(PathBuf),
    /// Pictures, video and avatars: placed in the scene as objects (or dragged onto the canvas).
    Place(Vec<PathBuf>),
    /// Sound files: soundboard pads.
    Sounds(Vec<PathBuf>),
    /// A `.cube` or `.png` look-up table: a LUT effect on the selected object.
    Lut(PathBuf),
    /// An automation (`automation.json`): added to Automations, switched off.
    Recipe(PathBuf),
    /// A kind this Lightair installs but doesn't load yet (looks, effect presets, transitions,
    /// themes, fonts, shaders).
    Later,
    /// Nothing the app can read was found at its path.
    Empty,
}

/// One content entry of an installed package.
#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    pub name: String,
    pub how: Use,
}

const IMAGE: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tga", "heic"];
const VIDEO: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi"];
const AUDIO: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg", "aiff"];
const AVATAR: &[&str] = &["vrm", "glb", "inp", "inx", "lairava"];

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn is_live2d(path: &Path) -> bool {
    file_name(path).to_lowercase().ends_with(".model3.json")
}

/// The files at `path` (itself, or what's in the folder and the folders under it, up to a
/// few levels), by name, that `keep` accepts. A Live2D model's folder counts as its
/// `.model3.json` alone.
fn files_in(path: &Path, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| !file_name(p).starts_with('.')).collect();
        paths.sort_by_key(|p| file_name(p).to_lowercase());
        // a Live2D model: its model file stands for the folder
        if let Some(model) = paths.iter().find(|p| is_live2d(p)) {
            if keep(model) {
                out.push(model.clone());
            }
            return;
        }
        for p in paths {
            if p.is_dir() {
                if depth < 4 {
                    walk(&p, depth + 1, keep, out);
                }
            } else if keep(&p) {
                out.push(p);
            }
        }
    }
    if path.is_file() {
        return if keep(path) { vec![path.to_path_buf()] } else { vec![] };
    }
    let mut out = Vec::new();
    walk(path, 0, keep, &mut out);
    out
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A content folder's own file (`scene.json`, `automation.json`), or the path itself when it's
/// a file, or the first file in the folder with that extension.
fn main_file(path: &Path, name: &str, ext: &str) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    let named = path.join(name);
    if named.is_file() {
        return Some(named);
    }
    files_in(path, &|p| ext_of(p) == ext).into_iter().next()
}

/// What a package's contents are and how the app uses each (read from its folder once until
/// something is installed or removed: the panel asks as it draws).
pub fn items(installed: &Installed) -> Vec<Item> {
    /// Each package folder's items, and the generation they're for.
    type Kept = Option<(u64, std::collections::HashMap<PathBuf, Vec<Item>>)>;
    static CACHE: Mutex<Kept> = Mutex::new(None);
    let now = generation();
    if let Some((g, map)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *g == now
        && let Some(list) = map.get(&installed.path)
    {
        return list.clone();
    }
    let list = read_items(installed);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.as_ref().is_none_or(|(g, _)| *g != now) {
        *cache = Some((now, std::collections::HashMap::new()));
    }
    if let Some((_, map)) = cache.as_mut() {
        map.insert(installed.path.clone(), list.clone());
    }
    list
}

fn read_items(installed: &Installed) -> Vec<Item> {
    installed
        .manifest
        .contents
        .iter()
        .map(|c| {
            let path = installed.content_path(&c.path);
            let base = c.path.rsplit('/').next().unwrap_or(&c.path);
            let mut name = pretty(
                Path::new(base).file_stem().map(|s| s.to_string_lossy().into_owned()).as_deref().unwrap_or(base),
            );
            let how = match &c.kind {
                Kind::Widget => {
                    let dir = if path.is_dir() {
                        path.clone()
                    } else {
                        path.parent().map(Path::to_path_buf).unwrap_or_default()
                    };
                    if let Some(n) =
                        read_json(&dir.join("manifest.json")).and_then(|m| m["name"].as_str().map(str::to_string))
                        && !n.trim().is_empty()
                    {
                        name = n;
                    }
                    if dir.join("index.html").is_file()
                        || !files_in(&dir, &|p| matches!(ext_of(p).as_str(), "html" | "htm" | "js")).is_empty()
                    {
                        Use::Widget(dir)
                    } else {
                        Use::Empty
                    }
                }
                Kind::Template => {
                    match main_file(&path, "scene.json", "scene").or_else(|| main_file(&path, "scene.json", "json")) {
                        Some(file) => {
                            if let Some(n) = read_json(&file).and_then(|v| v["name"].as_str().map(str::to_string))
                                && !n.trim().is_empty()
                            {
                                name = n;
                            }
                            Use::Scene(file)
                        }
                        None => Use::Empty,
                    }
                }
                Kind::Media | Kind::Avatar => {
                    let files = files_in(&path, &|p| {
                        let e = ext_of(p);
                        IMAGE.contains(&e.as_str())
                            || VIDEO.contains(&e.as_str())
                            || AUDIO.contains(&e.as_str())
                            || AVATAR.contains(&e.as_str())
                            || is_live2d(p)
                    });
                    if files.is_empty() { Use::Empty } else { Use::Place(files) }
                }
                Kind::Sound => {
                    let files = files_in(&path, &|p| AUDIO.contains(&ext_of(p).as_str()));
                    if files.is_empty() { Use::Empty } else { Use::Sounds(files) }
                }
                Kind::Lut => {
                    match files_in(&path, &|p| matches!(ext_of(p).as_str(), "cube" | "png")).into_iter().next() {
                        Some(file) => Use::Lut(file),
                        None => Use::Empty,
                    }
                }
                Kind::Recipe => match main_file(&path, "automation.json", "json") {
                    Some(file) => {
                        if let Some(n) = read_json(&file).and_then(|v| v["name"].as_str().map(str::to_string))
                            && !n.trim().is_empty()
                        {
                            name = n;
                        }
                        Use::Recipe(file)
                    }
                    None => Use::Empty,
                },
                _ => Use::Later,
            };
            Item { kind: c.kind.clone(), name, how }
        })
        .collect()
}

/// A widget from an installed package, as Add Object lists it.
#[derive(Clone, Debug)]
pub struct WidgetItem {
    pub name: &'static str,
    /// The package's name.
    pub package: &'static str,
    pub id: PackageId,
    pub version: Version,
    pub dir: PathBuf,
    /// A script plugin's overlay (its id): the page talks to the script.
    pub overlay: Option<String>,
}

/// The same text, kept for the rest of the run (Add Object's lists take `&'static str`); each
/// different text is kept once.
fn intern(text: &str) -> &'static str {
    static SEEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if let Some(s) = set.get(text) {
        return s;
    }
    let s: &'static str = Box::leak(text.to_string().into_boxed_str());
    set.insert(s);
    s
}

/// Every widget in the installed, usable packages (the newest version of each package).
pub fn widgets() -> Arc<Vec<WidgetItem>> {
    static CACHE: Mutex<Option<(u64, Arc<Vec<WidgetItem>>)>> = Mutex::new(None);
    let now = generation();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((g, list)) = cache.as_ref()
        && *g == now
    {
        return list.clone();
    }
    let mut out = Vec::new();
    for versions in by_package() {
        let Some(newest) = versions.iter().find(|i| problems(i).is_empty()) else { continue };
        for item in items(newest) {
            if let Use::Widget(dir) = item.how {
                out.push(WidgetItem {
                    name: intern(&item.name),
                    package: intern(&newest.manifest.name),
                    id: newest.id().clone(),
                    version: newest.version().clone(),
                    dir,
                    overlay: None,
                });
            }
        }
    }
    let list = Arc::new(out);
    *cache = Some((now, list.clone()));
    drop(cache);
    // running scripts' overlays (they change as scripts start: not cached)
    let overlays = crate::scripts_host::overlays();
    if overlays.is_empty() {
        return list;
    }
    let mut all = (*list).clone();
    for (pkg, version, o, dir) in overlays {
        let (Ok(id), Ok(version)) = (PackageId::new(&pkg), Version::parse(&version)) else { continue };
        all.push(WidgetItem {
            name: intern(&o.title),
            package: intern(&display_name(&pkg)),
            id,
            version,
            dir,
            overlay: Some(o.id),
        });
    }
    Arc::new(all)
}

/// The settings value that marks a source as coming from `installed`.
pub fn mark(id: &PackageId, version: &Version) -> Value {
    serde_json::json!({"id": id.as_str(), "version": version.to_string(), "hosts": hosts_of(id, version)})
}

/// Whether a page from package `id` may reach `host` now (`lightair_web::set_policy`): nothing
/// once every installed version of it is withdrawn; its own origin otherwise; another host only
/// while a granted `network:` permission of it covers that host.
pub fn page_policy(id: &str, host: &str, same_origin: bool) -> bool {
    let list = installed();
    let versions: Vec<&Installed> = list.iter().filter(|i| i.id().as_str() == id).collect();
    if !versions.is_empty() && versions.iter().all(|i| crate::catalogs::revoked_reason(id, i.version()).is_some()) {
        return false;
    }
    if same_origin {
        return true;
    }
    versions.iter().any(|i| {
        i.manifest.permissions.iter().filter(|p| crate::grants::is_granted(id, p)).any(|p| match p.strip_prefix("network:") {
            Some("*") => true,
            Some(rule) if rule.starts_with("localhost") => false,
            Some(rule) => match rule.strip_prefix("*.") {
                Some(base) => host == base || host.ends_with(&format!(".{base}")),
                None => rule == host,
            },
            None => false,
        })
    })
}

/// A package's name for notices and the activity panel (its id when it isn't installed).
pub fn display_name(id: &str) -> String {
    installed().iter().find(|i| i.id().as_str() == id).map(|i| i.manifest.name.clone()).unwrap_or_else(|| id.to_string())
}

/// The internet hosts a package declared (`network:<host>`, `network:*` as `*`): the only ones
/// its web pages may reach (`lightair_web::PageOptions::allow`).
pub fn hosts_of(id: &PackageId, version: &Version) -> Vec<String> {
    // a withdrawn package's pages reach nothing
    if crate::catalogs::revoked_reason(id.as_str(), version).is_some() {
        return Vec::new();
    }
    installed()
        .iter()
        .find(|i| i.id() == id && i.manifest.version == *version)
        .map(|i| {
            i.manifest
                .permissions
                .iter()
                .filter(|p| crate::grants::is_granted(id.as_str(), p))
                .filter_map(|p| p.strip_prefix("network:"))
                .filter(|h| !h.starts_with("localhost"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A package widget's folder for its own files, on this computer: `files` as it is when it's
/// there, else the same folder in this computer's store (a show made on another computer, with
/// the package installed here), from the source's package mark.
pub fn local_widget_files(files: &str, settings: &Value) -> Option<String> {
    if Path::new(files).is_dir() {
        return Some(files.to_string());
    }
    let mark = settings.get(MARK)?;
    let (id, version) = (mark["id"].as_str()?, mark["version"].as_str()?);
    let at = files.find(&format!("{id}/{version}/")).map(|i| i + id.len() + version.len() + 2)?;
    let (id, version) = (PackageId::new(id).ok()?, Version::parse(version).ok()?);
    let here = store()?.path_of(&id, &version).join(&files[at..]);
    here.is_dir().then(|| here.to_string_lossy().into_owned())
}

/// A widget's size from the `manifest.json` beside its files (a `.lwidget`'s), if it says.
pub fn widget_size(dir: &Path) -> Option<(u32, u32)> {
    let m = read_json(&dir.join("manifest.json"))?;
    let s = m["size"].as_array()?;
    Some((s.first()?.as_u64()? as u32, s.get(1)?.as_u64()? as u32))
}

/// A package's own arrangement of its widgets (`layout.json` at its root; a widget pack's
/// overview): each widget's top-left, by its folder's name, on a canvas of `canvas`'s size.
pub struct WidgetLayout {
    pub canvas: (f32, f32),
    pub places: BTreeMap<String, (f32, f32)>,
}

/// `installed`'s `layout.json`, if it has one that reads and names a canvas and a place.
pub fn widget_layout(installed: &Installed) -> Option<WidgetLayout> {
    let v = read_json(&installed.path.join("layout.json"))?;
    let pair = |v: &Value| -> Option<(f32, f32)> {
        let a = v.as_array()?;
        Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32))
    };
    let canvas = pair(&v["canvas"]).filter(|(w, h)| *w >= 1.0 && *h >= 1.0)?;
    let places: BTreeMap<String, (f32, f32)> = v["widgets"]
        .as_object()?
        .iter()
        .filter_map(|(k, p)| pair(p).filter(|(x, y)| x.is_finite() && y.is_finite()).map(|p| (k.clone(), p)))
        .collect();
    (!places.is_empty()).then_some(WidgetLayout { canvas, places })
}

// ------------------------------------------------------------ installing

/// Where a package being installed comes from, for the install screen (plugins.md §3.8).
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    /// Lightair's catalog checked it; `reviewed` when an admin reviewed it too (native helpers).
    Lightair { reviewed: bool },
    Community { name: String },
    File,
    Folder,
    /// A git repository at a tag, branch or commit (`lightair://install?git=…&rev=…`).
    Git { url: String, rev: String },
}

impl Origin {
    /// The install screen's line about it.
    pub fn line(&self) -> String {
        match self {
            Origin::Lightair { reviewed: true } => "Checked by Lightair · Reviewed".into(),
            Origin::Lightair { reviewed: false } => "Checked by Lightair".into(),
            Origin::Community { name } => format!("From {name}, not checked by Lightair"),
            Origin::File | Origin::Folder => "Not from a catalog, not checked by anyone".into(),
            Origin::Git { url, rev } => format!("From {url} at {rev}, not checked by anyone"),
        }
    }

    pub fn is_lightair(&self) -> bool {
        matches!(self, Origin::Lightair { .. })
    }
}

/// A package read for the install screen: what it is and adds, what it may do, its size and
/// where it's from.
pub struct Prepared {
    pub path: PathBuf,
    pub name: String,
    pub id: String,
    pub version: String,
    pub summary: String,
    pub size: u64,
    pub licence: String,
    pub author: String,
    /// This version with these contents is installed already.
    pub already: bool,
    pub origin: Origin,
    /// What it declares (catalog formats §6).
    pub permissions: Vec<String>,
    /// What an installed version of it didn't declare (asked about on their own).
    pub new_permissions: Vec<String>,
    /// What it may ask for later, while it runs (not granted now).
    pub optional_permissions: Vec<String>,
    /// It runs outside the sandbox on this computer.
    pub full_access: bool,
    /// The package read (folders and `.airpkg`s), installed as read; `None` for a `.lwidget`.
    package: Option<Package>,
    /// The store's record of where it came from, when not its path (a catalog).
    source: Option<Source>,
    /// A download to delete once installed or cancelled.
    temporary: bool,
}

impl Prepared {
    /// A package downloaded from a catalog and checked against its attestation.
    pub fn from_download(path: PathBuf, package: Package, origin: Origin, source: Source) -> Prepared {
        let mut p = Prepared::of_package(path, package, origin);
        p.source = Some(source);
        p.temporary = true;
        p
    }

    fn of_package(path: PathBuf, package: Package, origin: Origin) -> Prepared {
        let m = &package.manifest;
        let already = store()
            .and_then(|s| s.get(&m.id, &m.version).ok().flatten())
            .is_some_and(|i| i.record.content_sha256 == package.content_sha256);
        let previous: Option<HashSet<String>> =
            installed().iter().filter(|i| i.id() == &m.id).max_by(|a, b| a.version().cmp(b.version())).map(|i| i.manifest.permissions.iter().cloned().collect());
        let new_permissions = match &previous {
            Some(had) => m.permissions.iter().filter(|p| !had.contains(*p)).cloned().collect(),
            None => Vec::new(),
        };
        Prepared {
            name: m.name.clone(),
            id: m.id.to_string(),
            version: m.version.to_string(),
            summary: m.summary(),
            size: package.size,
            licence: m.licence.clone(),
            author: m.author.clone(),
            already,
            origin,
            permissions: m.permissions.clone(),
            new_permissions,
            optional_permissions: m.optional_permissions.clone(),
            full_access: m.full_access_on(lightair_packages::catalog::Target::current()),
            path,
            package: Some(package),
            source: None,
            temporary: false,
        }
    }

    /// Each permission in plain words, new ones marked.
    pub fn permission_lines(&self) -> Vec<String> {
        self.permissions
            .iter()
            .map(|p| {
                let words = lightair_packages::Permission::parse(p).map_or_else(|_| p.clone(), |q| q.describe());
                if self.new_permissions.contains(p) { format!("{words} (new)") } else { words }
            })
            .collect()
    }

    /// What it may ask for later, in words (the install screen's "May ask later for").
    pub fn optional_lines(&self) -> Vec<String> {
        self.optional_permissions
            .iter()
            .map(|p| lightair_packages::Permission::parse(p).map_or_else(|_| p.clone(), |q| q.describe()))
            .collect()
    }

    /// Deletes a download (or a git clone) once installed or cancelled.
    pub fn discard(self) {
        if self.temporary {
            if self.path.is_dir() {
                let _ = std::fs::remove_dir_all(&self.path);
            } else {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Clones a git repository at `rev` (a tag, branch or commit) into a staging folder of the store
/// and reads it as a package, for the install screen (`git` must be installed). Only `https://`
/// addresses: no local paths or other transports. The install records the exact commit.
pub fn prepare_git(url: &str, rev: &str) -> Result<Prepared, String> {
    // development builds also take a local repository, for checks
    let local = cfg!(debug_assertions) && url.starts_with("file://");
    if !(url.starts_with("https://") || local) || url.contains(char::is_whitespace) {
        return Err("A package's git address must start with https://".into());
    }
    if rev.is_empty() || rev.starts_with('-') || rev.contains(char::is_whitespace) {
        return Err("Name the tag, branch or commit to install".into());
    }
    let store = store().ok_or("the packages folder can't be made")?;
    let staging = store.root().join(format!(
        ".staging-git-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    ));
    let git = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new("git")
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| format!("git couldn't run (is it installed?): {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("git failed").to_string())
        }
    };
    let dir = staging.to_string_lossy().into_owned();
    // a tag or branch shallowly; a commit needs the history
    if git(&["clone", "--quiet", "--depth", "1", "--branch", rev, "--", url, &dir]).is_err() {
        let _ = std::fs::remove_dir_all(&staging);
        git(&["clone", "--quiet", "--", url, &dir]).map_err(|e| format!("Couldn't clone {url}: {e}"))?;
        if let Err(e) = git(&["-C", &dir, "checkout", "--quiet", rev]) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("{rev} isn't in {url}: {e}"));
        }
    }
    let commit = git(&["-C", &dir, "rev-parse", "HEAD"]).unwrap_or_else(|_| rev.to_string());
    let _ = std::fs::remove_dir_all(staging.join(".git"));
    let package = match open_package(&staging) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let mut p = Prepared::of_package(staging, package, Origin::Git { url: url.to_string(), rev: rev.to_string() });
    p.source = Some(Source::Git { url: url.to_string(), rev: commit });
    p.temporary = true;
    Ok(p)
}

/// Reads what's at `path` for the install prompt; the error is a sentence to show.
pub fn prepare(path: &Path) -> Result<Prepared, String> {
    let store = store().ok_or("the packages folder can't be made")?;
    let lwidget = !path.is_dir() && ext_of(path) == "lwidget";
    if lwidget {
        // unpacked in a hidden folder of the store (cleared at the next start if left)
        let scratch = store.root().join(format!(
            ".staging-preview-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let manifest = lightair_packages::lwidget::to_folder(path, &scratch, None);
        let _ = std::fs::remove_dir_all(&scratch);
        let manifest = manifest.map_err(|e| e.to_string())?;
        return Ok(Prepared {
            path: path.to_path_buf(),
            name: manifest.name.clone(),
            id: manifest.id.to_string(),
            version: manifest.version.to_string(),
            summary: manifest.summary(),
            size: std::fs::metadata(path).map_or(0, |m| m.len()),
            licence: manifest.licence.clone(),
            author: manifest.author.clone(),
            already: false,
            origin: Origin::File,
            permissions: manifest.permissions.clone(),
            new_permissions: Vec::new(),
            optional_permissions: Vec::new(),
            full_access: false,
            package: None,
            source: None,
            temporary: false,
        });
    }
    let package = open_package(path)?;
    let origin = if path.is_dir() { Origin::Folder } else { Origin::File };
    Ok(Prepared::of_package(path.to_path_buf(), package, origin))
}

/// Reads a package with what this Lightair runs ([`limits`]).
pub fn open_package(path: &Path) -> Result<Package, String> {
    let package = Package::open_with(path, limits()).map_err(|e| e.to_string())?;
    match problems_of(&package.manifest).into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(package),
    }
}

/// Installs what `prepare` read; the error is a sentence to show.
pub fn install(prepared: Prepared) -> Result<Install, String> {
    let store = store().ok_or("the packages folder can't be made")?;
    let result = match (&prepared.package, &prepared.source) {
        (Some(package), Some(source)) => store.install_with(package, source.clone(), limits().max_tier),
        (Some(package), None) => store.install_with(package, Source::for_path(&prepared.path), limits().max_tier),
        (None, _) => store.install_path(&prepared.path),
    };
    prepared.discard();
    changed();
    result.map_err(|e| e.to_string())
}

/// Removes one installed version, or every version of a package (`None`).
pub fn remove(id: &PackageId, version: Option<&Version>) -> Result<(), String> {
    let store = store().ok_or("the packages folder can't be made")?;
    let result = match version {
        Some(v) => store.remove(id, v),
        None => {
            crate::grants::forget(id.as_str());
            crate::grants::forget_optional(id.as_str());
            store.remove_all(id).map(|_| ())
        }
    };
    changed();
    result.map_err(|e| e.to_string())
}

// ------------------------------------------------------------ shows

/// The packages something in `workspace` comes from, with the version when it's known: files
/// in the store (pictures, video, sounds, scenes' media, LUTs), and sources marked with
/// [`MARK`] (widgets).
pub fn used_by(workspace: &Workspace) -> BTreeMap<PackageId, Option<Version>> {
    serde_json::to_value(workspace).map(|v| used_in(&v)).unwrap_or_default()
}

/// [`used_by`] for any part of a show as JSON (a source, a scene).
pub fn used_in(value: &Value) -> BTreeMap<PackageId, Option<Version>> {
    let mut out = BTreeMap::new();
    let Some(store) = store() else { return out };
    let root = store.root().to_string_lossy().into_owned();
    fn walk(v: &Value, root: &str, out: &mut BTreeMap<PackageId, Option<Version>>) {
        match v {
            Value::String(s) => {
                let Some(rest) = s.strip_prefix(root) else { return };
                let mut parts = rest.split(['/', '\\']).filter(|p| !p.is_empty());
                if let Some(Ok(id)) = parts.next().map(PackageId::new) {
                    let version = parts.next().and_then(|v| Version::parse(v).ok());
                    out.entry(id).or_insert(version);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, root, out)),
            Value::Object(m) => {
                if let Some(Ok(id)) = m.get(MARK).and_then(|p| p["id"].as_str()).map(PackageId::new) {
                    let version = m[MARK]["version"].as_str().and_then(|v| Version::parse(v).ok());
                    out.entry(id).or_insert(version);
                }
                m.values().for_each(|x| walk(x, root, out));
            }
            _ => {}
        }
    }
    walk(value, &root, &mut out);
    out
}

/// Brings the show's `packages.json` and `packages-lock.json` up to date with what it uses: each
/// package something in it comes from is needed (at the version it uses), and the lock is
/// resolved again (dependencies included). Entries nothing uses any more stay until Remove
/// unused. A show that uses no packages and never had the files gets none. Called when the
/// show is saved.
/// Writes which packages the show uses (packages.json, packages-lock.json), one writer at a time:
/// a show's newest state always lands last (`compact` writes on a thread of its own).
pub fn record_show(dir: &Path, workspace: &Workspace) {
    record_show_as(next_show_record(), dir, workspace)
}

/// The order show records were asked for in: one asked earlier never overwrites a later one.
static SHOW_RECORDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SHOW_WRITTEN: parking_lot::Mutex<Option<std::collections::HashMap<std::path::PathBuf, u64>>> = parking_lot::Mutex::new(None);

/// A number for a show record asked for now.
pub fn next_show_record() -> u64 {
    SHOW_RECORDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// [`record_show`] for a record numbered `n` (by [`next_show_record`] when it was asked for):
/// skipped when a later one was written already.
pub fn record_show_as(n: u64, dir: &Path, workspace: &Workspace) {
    let mut written = SHOW_WRITTEN.lock();
    let last = written.get_or_insert_with(Default::default).entry(dir.to_path_buf()).or_insert(0);
    if n < *last {
        return;
    }
    *last = n;
    write_show_record(dir, workspace);
}

fn write_show_record(dir: &Path, workspace: &Workspace) {
    let had = dir.join(lightair_packages::PROJECT_FILE).exists();
    let used = used_by(workspace);
    if used.is_empty() && !had {
        return;
    }
    let mut project = match Project::load(dir) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(%e, "couldn't read the show's packages");
            return;
        }
    };
    let installed = installed();
    let mut changed = false;
    for (id, version) in &used {
        let locked = project.lock.packages.get(id).map(|l| l.version.clone());
        let pick = installed
            .iter()
            .filter(|i| i.id() == id)
            .filter(|i| match (version, &locked) {
                (Some(v), _) => i.version() == v,
                (None, Some(v)) => i.version() == v,
                (None, None) => true,
            })
            .max_by(|a, b| a.version().cmp(b.version()));
        if let Some(i) = pick {
            changed |= project.add(i);
        }
    }
    let resolution = project.resolve(&installed, &Default::default());
    changed |= project.apply(&resolution);
    if (changed || !had)
        && let Err(e) = project.save()
    {
        tracing::warn!(%e, "couldn't save the show's packages");
    }
}

/// What the show in `dir` needs: its packages resolved against the store (`None` when it
/// needs none, or its files can't be read).
pub fn check_show(dir: &Path) -> Option<(Project, Resolution)> {
    let project = Project::load(dir).map_err(|e| tracing::warn!(%e, "couldn't read the show's packages")).ok()?;
    if project.requirements.packages.is_empty() {
        return None;
    }
    let resolution = project.resolve(&installed(), &Default::default());
    Some((project, resolution))
}

/// Drops the show's packages nothing in it comes from any more; returns how many went.
pub fn remove_unused(dir: &Path, workspace: &Workspace) -> Result<usize, String> {
    let mut project = Project::load(dir).map_err(|e| e.to_string())?;
    let used = used_by(workspace).into_keys().collect();
    let removed = project.remove_unused(&used, &installed());
    project.save().map_err(|e| e.to_string())?;
    Ok(removed.len())
}

// ------------------------------------------------------------ shows carrying their packages

/// The folder inside a show where its packages' `.airpkg` files travel with it.
pub const BUNDLED: &str = "Packages";

/// A bundled file's name: `<id>-<version>.airpkg`.
fn bundled_name(id: &PackageId, version: &Version) -> String {
    format!("{id}-{version}.{}", lightair_packages::ARCHIVE_EXTENSION)
}

/// Copies the show at `show_dir` to `dest` (a new folder) with the `.airpkg` file of every
/// package its lock names, written from the installed copies into `dest/Packages/`. Opening the
/// copy on another computer offers to install them from there. Returns how many were bundled.
pub fn export_show(show_dir: &Path, dest: &Path) -> Result<usize, String> {
    if dest.exists() {
        return Err(format!("{} already exists", dest.display()));
    }
    if dest.starts_with(show_dir) {
        return Err("The copy can't go inside the show itself".into());
    }
    copy_tree(show_dir, dest).map_err(|e| format!("Couldn't copy the show: {e}"))?;
    let project = Project::load(show_dir).map_err(|e| e.to_string())?;
    let store = store().ok_or("the packages folder can't be made")?;
    let out = dest.join(BUNDLED);
    let mut n = 0;
    for (id, locked) in &project.lock.packages {
        let Some(installed) = store.get(id, &locked.version).ok().flatten() else {
            tracing::warn!("{id} {} isn't installed here, so it isn't bundled", locked.version);
            continue;
        };
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        lightair_packages::export::write_archive_with(&installed.path, &out.join(bundled_name(id, &locked.version)), limits())
            .map_err(|e| format!("Couldn't bundle {id}: {e}"))?;
        n += 1;
    }
    Ok(n)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The bundled `.airpkg` files in a show for packages it needs and this computer lacks.
pub fn bundled_for(show_dir: &Path, missing: &[(PackageId, Option<Version>)]) -> Vec<PathBuf> {
    let dir = show_dir.join(BUNDLED);
    missing
        .iter()
        .filter_map(|(id, version)| {
            let version = version.as_ref()?;
            let path = dir.join(bundled_name(id, version));
            path.is_file().then_some(path)
        })
        .collect()
}

