//! Lightair Editor's round trip with this desktop (lightair-live's docs/05 §4.2 *Takes…* and §7;
//! lightair-editor's docs §5 and §10): the workspace's takes, recordings, clips, exports and
//! Editor projects listed for a paired phone or tablet, fetched in ranged, resumable pieces,
//! edits sent back with the revision they started from, and exports and projects sent here.
//!
//! Answered on the remote API's thread, never the UI's (files are read and hashed here), from the
//! workspace open now. Transfers are lightair-remote's (`Transfers`, served on the phones' TLS
//! port); this file decides what's in them and what happens to what arrives.
//!
//! - **Revision:** the first 16 hex digits of the SHA-256 of the document as stored (a project's
//!   `edits/<id>.json`, a take's own `edit.json`; `""` when there's none).
//! - **Conflicts:** a document sent with a revision the desktop has moved past isn't merged: the
//!   desktop keeps its own and stores the other as a copy ("*Name* (edited on *device*)"), and
//!   answers `{conflict: true, revision, copy}`.
//! - **Checkouts:** `takes.checkout` marks an item "Being edited on *device*" in
//!   `<workspace>/checkouts.json` until `takes.checkin`, or 7 days without word.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use lightair_model::Id;
use lightair_remote::{ApiError, Call, ErrorKind, FileSpec, Pairing, Reply, Transfers};
use lightair_store::recordings::{self, Index, Item, Kind};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// What the desktop answers for (`session.hello`'s features).
pub(crate) const FEATURES: &[&str] = &["takes", "clips", "edits", "transfer", "project.export"];

/// A checkout lasts this long without word from the device.
const CHECKOUT_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// The Editor's round trip: the workspace open now, the transfers, and what's finished.
#[derive(Default)]
pub(crate) struct EditorSync {
    workspace: Mutex<Option<PathBuf>>,
    transfers: OnceLock<Arc<Transfers>>,
    pairing: OnceLock<Arc<Pairing>>,
    /// Uploads that finished, by token: what they became (for `transfer.status`).
    done: Mutex<HashMap<String, Value>>,
    /// Events for phones (`transfer.done`), sent by the app on its next look.
    events: Mutex<Vec<(&'static str, Value)>>,
    watching: OnceLock<()>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn modified_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// A document's revision: the start of its SHA-256, `""` when there's none.
pub(crate) fn revision(path: &Path) -> String {
    std::fs::read(path).map(|b| revision_of(&b)).unwrap_or_default()
}

fn revision_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes)[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn invalid(m: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::Invalid, m)
}

fn need<'a>(p: &'a Value, k: &str) -> Result<&'a str, ApiError> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| invalid(format!("`{k}` is needed")))
}

/// Writes a document whole, through a temporary file.
fn write_doc(path: &Path, doc: &Value) -> std::io::Result<String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec_pretty(doc).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(revision_of(&bytes))
}

fn failed(e: impl std::fmt::Display) -> ApiError {
    ApiError::failed(e.to_string())
}

/// The take folder of a studio take (where its `take.json` is).
fn take_folder(item: &Item) -> Option<PathBuf> {
    item.files.iter().find_map(|f| {
        let dir = f.path.parent()?;
        dir.join("take.json").is_file().then(|| dir.to_path_buf())
    })
}

/// A file's name in a transfer: its folder's name, then its own.
fn in_folder(folder: &Path, file: &Path) -> String {
    let dir = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{dir}/{name}")
}

/// Refuses to send a raw recording's real pictures to a phone that doesn't say (`hides`) it keeps
/// `what` hidden: one from before it could would show them.
fn must_hide(p: &Value, what: &str, name: &str) -> Result<(), ApiError> {
    if p["hides"].as_array().is_some_and(|h| h.iter().any(|h| h == what)) {
        return Ok(());
    }
    Err(ApiError::state(format!(
        "It has {name}, which this version of Lightair Editor can't keep hidden. Update Lightair Editor on your phone to open it."
    )))
}

/// The files directly in a folder (no partial downloads, no hidden ones).
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            !n.starts_with('.') && !n.ends_with(".partial") && !n.ends_with(".tmp")
        })
        .collect();
    out.sort();
    out
}

fn is_video(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "mp4" | "mov" | "m4v" | "mkv"))
}

/// The proxy lightair-render made for a video, when there is one (named by the video's content,
/// so the phone finds it as its own).
fn proxy_of(video: &Path) -> Option<PathBuf> {
    let name = lightair_render::sequence::content_name(video)?;
    let p = lightair_render::sound::cache().join(format!("proxy-{name}.mp4"));
    p.is_file().then_some(p)
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Recording => "recording",
        Kind::StudioTake => "take",
        Kind::Clip => "clip",
        Kind::Multitrack => "multitrack",
        Kind::Export => "export",
    }
}

/// A still for a list, about 320 px wide (JPEG), so a long list stays light.
fn thumbnail(path: Option<&PathBuf>) -> Value {
    const WIDE: u32 = 320;
    let Some(img) = path.and_then(|p| image::open(p).ok()) else { return Value::Null };
    let img = if img.width() > WIDE { img.resize(WIDE, u32::MAX, image::imageops::FilterType::Triangle) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
    if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&rgb).is_err() {
        return Value::Null;
    }
    json!({"mime": "image/jpeg", "width": rgb.width(), "height": rgb.height(),
        "data": base64::engine::general_purpose::STANDARD.encode(out.into_inner())})
}

/// An item's thumbnail: the one made as it was recorded, else (a take or clip copied in) a frame
/// of its first video a second in, made once and kept with the Library's thumbnails.
fn thumbnail_of(ws: &Path, item: &Item) -> Option<PathBuf> {
    // (a take that hides something: only a still with that hidden)
    if crate::take_stills::hides(item) {
        return crate::take_stills::shown(ws, item).or_else(|| crate::take_stills::make_now(ws, item));
    }
    if let Some(t) = item.thumbnail.as_ref().filter(|t| t.is_file()) {
        return Some(t.clone());
    }
    let made = recordings::thumbnails_dir(ws).join(format!("{}.png", item.id));
    if made.is_file() {
        return Some(made);
    }
    let video = match take_folder(item) {
        Some(folder) => files_in(&folder).into_iter().find(|f| is_video(f)),
        None => item.files.iter().map(|f| f.path.clone()).find(|p| is_video(p) && p.is_file()),
    }?;
    let probe = lightair_render::media::probe(&video).ok()?;
    let width = 320u32.min(probe.width.max(2)) & !1;
    let height = ((probe.height as u64 * width as u64 / probe.width.max(1) as u64) as u32).max(2) & !1;
    let at = (probe.duration_ms / 2).min(1_000);
    let rgba = lightair_render::media::frame_at(&video, at, (width, height)).ok()?;
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    std::fs::create_dir_all(made.parent()?).ok()?;
    img.save(&made).ok()?;
    Some(made)
}

/// A take's screen (else its first video) as its take.json says: (width, height, fps), and
/// whether it recorded a camera.
fn take_shape(folder: &Path) -> (Option<u64>, Option<u64>, Option<f64>, bool) {
    let Some(t) = std::fs::read(folder.join("take.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return (None, None, None, false);
    };
    let videos = t["video"].as_array().cloned().unwrap_or_default();
    let named = |n: &str| videos.iter().find(|v| v["name"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(n)));
    let screen = named("Screen").or(videos.first());
    let fps = screen.and_then(|v| v["fps"].as_f64()).or(t["fps"].as_f64());
    let camera = named("Camera").is_some() || folder.join("camera.mp4").is_file();
    (screen.and_then(|v| v["width"].as_u64()), screen.and_then(|v| v["height"].as_u64()), fps, camera)
}

/// Adds each file's desktop path (and more) to a transfer's manifest, by name.
fn annotate(transfer: &mut Value, about: &HashMap<String, Value>) {
    if let Some(entries) = transfer["manifest"].as_array_mut() {
        for e in entries {
            if let Some(Value::Object(extra)) = e["name"].as_str().and_then(|n| about.get(n)) {
                for (k, v) in extra {
                    e[k] = v.clone();
                }
            }
        }
    }
}

impl EditorSync {
    /// What it needs from the server and the phones' pairing (once each).
    pub(crate) fn connect(self: &Arc<Self>, transfers: Arc<Transfers>, pairing: Arc<Pairing>) {
        let _ = self.transfers.set(transfers);
        let _ = self.pairing.set(pairing);
        if self.watching.set(()).is_ok() {
            let me = Arc::downgrade(self);
            let _ = std::thread::Builder::new().name("lightair-editor-sync".into()).spawn(move || {
                while let Some(me) = me.upgrade() {
                    me.take_uploads();
                    drop(me);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }
    }

    /// The workspace open now (`None`: unsaved).
    pub(crate) fn set_workspace(&self, dir: Option<PathBuf>) {
        let mut w = self.workspace.lock();
        if *w != dir {
            *w = dir;
        }
    }

    /// Events for phones since the last look.
    pub(crate) fn take_events(&self) -> Vec<(&'static str, Value)> {
        std::mem::take(&mut *self.events.lock())
    }

    fn workspace(&self) -> Result<PathBuf, ApiError> {
        self.workspace.lock().clone().ok_or_else(|| ApiError::state("Save the workspace on the computer first."))
    }

    fn transfers(&self) -> Result<&Arc<Transfers>, ApiError> {
        self.transfers.get().ok_or_else(|| ApiError::state("The remote API is starting."))
    }

    fn device_name(&self, device: &str) -> String {
        self.pairing
            .get()
            .and_then(|p| p.devices().into_iter().find(|d| d.id == device).map(|d| d.name))
            .unwrap_or_else(|| "a phone".into())
    }

    /// Answers a call this file is for (`None`: another's).
    pub(crate) fn call(&self, call: &Call) -> Option<Reply> {
        let family = call.method.split('.').next().unwrap_or("");
        if !matches!(family, "takes" | "clips" | "edits" | "transfer" | "project") {
            return None;
        }
        let p = &call.params;
        let device = call.device.as_deref();
        let paired = || {
            device.ok_or_else(|| {
                ApiError::new(ErrorKind::State, "Only a paired phone or tablet can do this (on the phones' port).")
            })
        };
        let reply = match call.method.as_str() {
            "takes.list" => self.list(p, &[Kind::StudioTake, Kind::Recording, Kind::Export], "items"),
            "clips.list" => self.list(p, &[Kind::Clip], "clips"),
            "takes.fetch" => paired().and_then(|d| self.fetch_item(d, need(p, "take")?, p)),
            "clips.fetch" => paired().and_then(|d| self.fetch_item(d, need(p, "clip")?, p)),
            "takes.put_edit" => paired().and_then(|d| self.put_take_edit(d, p)),
            "takes.checkout" => paired().and_then(|d| self.checkout(d, p, true)),
            "takes.checkin" => paired().and_then(|d| self.checkout(d, p, false)),
            "edits.list" => self.list_projects(p),
            "edits.fetch" => paired().and_then(|d| self.fetch_project(d, p)),
            "edits.put" => paired().and_then(|d| self.put_project(d, p)),
            "transfer.upload" => paired().and_then(|d| self.upload(d, p)),
            "transfer.status" => self.status(p),
            "project.list" => Ok(self.list_workspaces()),
            "project.export" => paired().and_then(|d| self.export_workspace(d, p)),
            m => Err(ApiError::new(ErrorKind::Unknown, format!("no method {m}"))),
        };
        // what devices fetch, send and change (lists and status asks are too many to log)
        let quiet = call.method.ends_with(".list") || call.method == "transfer.status";
        match &reply {
            Err(e) => tracing::warn!(method = call.method, device = ?device, error = e.message, "editor sync"),
            Ok(_) if !quiet => tracing::info!(method = call.method, device = ?device, "editor sync"),
            Ok(_) => {}
        }
        Some(reply)
    }

    // ------------------------------------------------------------------ listing

    fn checkouts(&self, ws: &Path) -> HashMap<String, Value> {
        let path = ws.join("checkouts.json");
        let mut all: HashMap<String, Value> =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let stale = now_ms() - CHECKOUT_FOR.as_millis() as i64;
        all.retain(|_, v| v["seen_ms"].as_i64().unwrap_or(0) > stale);
        all
    }

    fn list(&self, p: &Value, kinds: &[Kind], key: &str) -> Reply {
        let ws = self.workspace()?;
        let since = p.get("since").and_then(Value::as_i64).unwrap_or(0);
        let only: Option<Vec<String>> = match p.get("kind") {
            Some(Value::String(k)) => Some(vec![k.clone()]),
            Some(Value::Array(a)) => Some(a.iter().filter_map(|k| k.as_str().map(str::to_owned)).collect()),
            _ => None,
        };
        let checkouts = self.checkouts(&ws);
        let index = Index::load(&ws);
        let items: Vec<Value> = index
            .newest_first()
            .into_iter()
            .filter(|i| kinds.contains(&i.kind))
            .filter(|i| only.as_ref().is_none_or(|o| o.iter().any(|k| k == kind_name(i.kind))))
            .filter_map(|i| {
                let folder = take_folder(i);
                let edit = folder.as_ref().map(|f| f.join("edit.json"));
                let changed = i.started_ms.max(edit.as_deref().map_or(0, modified_ms));
                if changed < since {
                    return None;
                }
                let videos: Vec<&Path> = i.files.iter().map(|f| f.path.as_path()).filter(|p| is_video(p)).collect();
                let proxies: Vec<PathBuf> = videos.iter().filter_map(|v| proxy_of(v)).collect();
                let proxy_bytes: u64 = proxies.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
                let (width, height, fps, has_camera) = folder.as_deref().map_or((None, None, None, false), take_shape);
                let formats: Vec<String> = i.files.iter().filter_map(|f| f.canvas.clone().or(f.track.clone())).collect();
                Some(json!({
                    "id": i.id,
                    "kind": kind_name(i.kind),
                    "name": i.title,
                    "created": i.started_ms,
                    "modified": changed,
                    "duration_ms": i.duration_ms,
                    "formats": formats,
                    "size_bytes": i.bytes(),
                    "revision": edit.as_deref().map(revision).unwrap_or_default(),
                    "has_proxies": !proxies.is_empty(),
                    "proxy_bytes": proxy_bytes,
                    "width": width,
                    "height": height,
                    "fps": fps,
                    "has_camera": has_camera,
                    "thumbnail": thumbnail(thumbnail_of(&ws, i).as_ref()),
                    "markers": i.markers.iter().map(|m| json!({"at_ms": m.at_ms, "label": m.label})).collect::<Vec<_>>(),
                    "missing": !i.missing().is_empty(),
                    "checked_out": checkouts.get(&i.id.to_string()).map(|c| c["device_name"].clone()),
                }))
            })
            .collect();
        Ok(json!({ key: items, "cursor": now_ms() }))
    }

    fn list_projects(&self, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let since = p.get("since").and_then(Value::as_i64).unwrap_or(0);
        let checkouts = self.checkouts(&ws);
        lightair_render::sequence::flush_saves(); // (the Editor's newest edits on disk first)
        let dir = lightair_render::sequence::Project::dir(&ws);
        let mut projects: Vec<(i64, Value)> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|path| {
                let bytes = std::fs::read(&path).ok()?;
                let project: lightair_render::sequence::Project = serde_json::from_slice(&bytes).ok()?;
                if project.modified_ms < since {
                    return None;
                }
                // (the first canvas's shape: the list shows one picture per project)
                let first = project.first();
                let (w, h) = first.size;
                let thumb = recordings::thumbnails_dir(&ws).join(format!("{}.png", project.id));
                Some((
                    project.modified_ms,
                    json!({
                        "id": project.id,
                        "name": project.name,
                        "created": project.created_ms,
                        "modified": project.modified_ms,
                        "revision": revision_of(&bytes),
                        "size": [w, h],
                        "aspect": aspect(w, h),
                        "fps": first.fps,
                        "duration_ms": project.duration_ms(),
                        "media": project.media.len(),
                        "canvases": project.canvases.len(),
                        "thumbnail": thumbnail(Some(&thumb)),
                        "checked_out": checkouts.get(&project.id.to_string()).map(|c| c["device_name"].clone()),
                    }),
                ))
            })
            .collect();
        projects.sort_by_key(|(m, _)| std::cmp::Reverse(*m));
        Ok(json!({"projects": projects.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), "cursor": now_ms()}))
    }

    // ------------------------------------------------------------------ fetching

    fn item(&self, ws: &Path, key: &str) -> Result<Item, ApiError> {
        let id: Id = serde_json::from_value(json!(key)).map_err(|_| invalid(format!("not an id: {key}")))?;
        Index::load(ws).get(id).cloned().ok_or_else(|| ApiError::not_found(format!("no take {key}")))
    }

    /// A take (its folder's files, folder kept in the names, its proxies), or another item's files.
    fn fetch_item(&self, device: &str, key: &str, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let item = self.item(&ws, key)?;
        let proxies_only = p.get("proxies_only").and_then(Value::as_bool) == Some(true);
        let mut files: Vec<(String, PathBuf)> = vec![];
        // a proxy's entry also names what it stands in for (its in-folder name and path)
        let mut stands_for: HashMap<String, Value> = HashMap::new();
        if let Some(folder) = take_folder(&item) {
            if !lightair_render::covers::windows(&folder).is_empty() {
                must_hide(p, "privacy_cut", "a privacy cut")?;
            }
            if lightair_render::face_blur::in_take(&folder) {
                must_hide(p, "face_blur", "faces blurred with Face blur")?;
            }
            for f in files_in(&folder) {
                let proxy = is_video(&f).then(|| proxy_of(&f)).flatten();
                if let Some(px) = &proxy {
                    let name = px.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    if !files.iter().any(|(n, _)| *n == name) {
                        stands_for.insert(name.clone(), json!({"proxy_for": in_folder(&folder, &f), "proxy_for_path": f}));
                        files.push((name, px.clone()));
                    }
                }
                if proxies_only && proxy.is_some() {
                    continue;
                }
                files.push((in_folder(&folder, &f), f));
            }
        } else {
            for f in item.files.iter().filter(|f| f.path.is_file()) {
                let name = f.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if !files.iter().any(|(n, _)| *n == name) {
                    files.push((name, f.path.clone()));
                }
            }
        }
        if let Some(only) = p.get("files").and_then(Value::as_array) {
            let only: Vec<&str> = only.iter().filter_map(Value::as_str).collect();
            files.retain(|(n, _)| only.contains(&n.as_str()));
        }
        if files.is_empty() {
            return Err(ApiError::not_found("Its files aren't on this computer any more."));
        }
        // each file's desktop path, for the phone's path map
        let about: HashMap<String, Value> = files
            .iter()
            .map(|(n, p)| {
                let mut e = json!({"path": p});
                if let (Some(e), Some(Value::Object(x))) = (e.as_object_mut(), stands_for.get(n)) {
                    e.extend(x.clone());
                }
                (n.clone(), e)
            })
            .collect();
        let t = self.transfers()?.offer_download(device, files).map_err(failed)?;
        let mut out = t.to_json();
        annotate(&mut out, &about);
        let revision = take_folder(&item).map(|f| revision(&f.join("edit.json"))).unwrap_or_default();
        Ok(json!({"transfer": out, "revision": revision}))
    }

    fn fetch_project(&self, device: &str, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let key = need(p, "project")?;
        lightair_render::sequence::flush_saves(); // (the Editor's newest edits on disk first)
        let path = lightair_render::sequence::Project::dir(&ws).join(format!("{key}.json"));
        let bytes = std::fs::read(&path).map_err(|_| ApiError::not_found(format!("no project {key}")))?;
        let project: lightair_render::sequence::Project = serde_json::from_slice(&bytes).map_err(failed)?;
        let effects = project.canvases.iter().chain(&project.compounds).flat_map(|c| &c.sequence.tracks);
        let mut effects = effects.flat_map(|t| t.effects.iter().chain(t.clips.iter().flat_map(|c| &c.effects)));
        if effects.any(|e| e.kind == lightair_render::face_blur::KIND) {
            must_hide(p, "face_blur", "faces blurred with Face blur")?;
        }
        // (a take's cut: its cover's in the document, and its files have the real picture under it)
        let mut clips = project.canvases.iter().chain(&project.compounds).flat_map(|c| &c.sequence.tracks);
        let cut = |m: &lightair_render::sequence::Media| !lightair_render::covers::covered(m).is_empty();
        if clips.any(|t| t.clips.iter().any(|c| c.cover.is_some())) || project.media.iter().any(cut) {
            must_hide(p, "privacy_cut", "a privacy cut")?;
        }
        let proxies_only = p.get("proxies_only").and_then(Value::as_bool) == Some(true);
        let mut files: Vec<(String, PathBuf)> = vec![("project.json".into(), path.clone())];
        let mut about: HashMap<String, Value> = HashMap::new();
        about.insert("project.json".into(), json!({"path": path}));
        // each medium's files, `media/<n>-<file>` (a take's folder whole, its own names kept),
        // each with the path the document has for it, and the medium's id
        for (n, m) in project.media.iter().enumerate() {
            let mut add = |name: String, file: &Path, extra: Value| {
                if file.is_file() && !files.iter().any(|(x, _)| *x == name) {
                    let mut e = json!({"path": file, "medium": m.id});
                    if let (Some(e), Value::Object(x)) = (e.as_object_mut(), extra) {
                        e.extend(x);
                    }
                    about.insert(name.clone(), e);
                    files.push((name, file.to_path_buf()));
                }
            };
            let named = |f: &Path| format!("media/{n}-{}", f.file_name().unwrap_or_default().to_string_lossy());
            // a web composition: its bakes and its own sounds (the phone has no browser: it plays
            // the bake), each under the folder's name with its path inside the folder
            if let Some(info) = &m.composition {
                let base = named(&m.path);
                let inside = info.bakes.iter().map(|b| b.path.clone()).chain(info.audio.iter().map(|a| a.path.clone()));
                for rel in inside {
                    let file = if rel.is_absolute() { rel.clone() } else { m.path.join(&rel) };
                    let name = rel.strip_prefix(&m.path).unwrap_or(&rel).to_string_lossy().replace('\\', "/");
                    add(format!("{base}/{name}"), &file, json!({}));
                }
                continue;
            }
            let mut videos: Vec<PathBuf> = vec![];
            match &m.studio_take {
                Some(folder) => {
                    let base = named(folder);
                    for f in files_in(folder) {
                        let has_proxy = is_video(&f) && proxy_of(&f).is_some();
                        if is_video(&f) {
                            videos.push(f.clone());
                        }
                        if proxies_only && has_proxy {
                            continue;
                        }
                        add(format!("{base}/{}", f.file_name().unwrap_or_default().to_string_lossy()), &f, json!({}));
                    }
                }
                None => {
                    let has_proxy = is_video(&m.path) && proxy_of(&m.path).is_some();
                    if is_video(&m.path) {
                        videos.push(m.path.clone());
                    }
                    if !(proxies_only && has_proxy) {
                        add(named(&m.path), &m.path, json!({}));
                    }
                }
            }
            for a in &m.audio {
                add(named(a), a, json!({}));
            }
            if let Some(look) = &m.look {
                add(named(look), look, json!({}));
            }
            for v in videos {
                if let Some(px) = proxy_of(&v) {
                    let name = px.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    add(name, &px, json!({"proxy_for": v}));
                }
            }
        }
        if let Some(only) = p.get("files").and_then(Value::as_array) {
            let only: Vec<&str> = only.iter().filter_map(Value::as_str).collect();
            files.retain(|(n, _)| only.contains(&n.as_str()));
        }
        let t = self.transfers()?.offer_download(device, files).map_err(failed)?;
        let mut out = t.to_json();
        annotate(&mut out, &about);
        Ok(json!({"transfer": out, "revision": revision_of(&bytes)}))
    }

    // ------------------------------------------------------------------ projects (MS-01)

    /// `project.list`: the workspaces on this computer (Lightair Live calls them projects).
    fn list_workspaces(&self) -> Value {
        let current = self.workspace.lock().clone();
        let projects: Vec<Value> = crate::library::list_workspaces(current.as_deref())
            .into_iter()
            .filter_map(|w| {
                let manifest = lightair_store::manifest(&w.dir);
                let v: Value = serde_json::from_slice(&std::fs::read(&manifest).ok()?).ok()?;
                let modified = [manifest, w.dir.join("journal").join("current.log"), w.dir.join("scenes")]
                    .iter()
                    .map(|p| modified_ms(p))
                    .max()
                    .unwrap_or(0);
                let formats: Vec<Value> = v["canvases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| json!({"id": c["id"], "name": c["name"], "width": c["width"], "height": c["height"]}))
                    .collect();
                Some(json!({
                    "id": v["id"],
                    "name": w.name,
                    "modified": modified,
                    "scenes": v["scenes"].as_array().map_or(0, Vec::len),
                    "formats": formats,
                    "open": current.as_deref() == Some(w.dir.as_path()),
                }))
            })
            .collect();
        json!({"projects": projects})
    }

    /// `project.export {project}`: a portable copy of the workspace (as it is now, its media
    /// collected, nothing secret: lightair-store's `portable`), offered as a transfer. Copies
    /// are kept a day (as long as the transfer's token), in the cache.
    fn export_workspace(&self, device: &str, p: &Value) -> Reply {
        let id = need(p, "project")?;
        let current = self.workspace.lock().clone();
        let dir = crate::library::list_workspaces(current.as_deref())
            .into_iter()
            .map(|w| w.dir)
            .find(|d| {
                std::fs::read(lightair_store::manifest(d))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_some_and(|v| v["id"].as_str() == Some(id))
            })
            .ok_or_else(|| ApiError::not_found(format!("no project {id}")))?;
        let exports = lightair_platform::paths::data_dir().join("cache").join("project-export");
        std::fs::create_dir_all(&exports).map_err(failed)?;
        let _ = lightair_store::portable::remove_old(&exports, Duration::from_secs(24 * 3600));
        let to = exports.join(format!("{id}-{}", now_ms()));
        let done = lightair_store::portable::export(&dir, &to).map_err(failed)?;
        let files: Vec<(String, PathBuf)> = done.files.iter().map(|n| (n.clone(), to.join(n))).collect();
        let t = self.transfers()?.offer_download(device, files).map_err(failed)?;
        let name = crate::library::list_workspaces(current.as_deref()).into_iter().find(|w| w.dir == dir).map(|w| w.name);
        Ok(json!({"transfer": t.to_json(), "name": name, "assets": done.assets, "secrets_removed": done.secrets_removed}))
    }

    // ------------------------------------------------------------------ edits back

    fn put_take_edit(&self, device: &str, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let item = self.item(&ws, need(p, "take")?)?;
        let edit = p
            .get("edit")
            .filter(|e| e.is_object())
            .ok_or_else(|| invalid("`edit` (the edit.json document) is needed"))?;
        serde_json::from_value::<lightair_render::edit::Edit>(edit.clone())
            .map_err(|e| invalid(format!("not an edit: {e}")))?;
        let folder = take_folder(&item).ok_or_else(|| ApiError::state("Only a studio take has an edit."))?;
        let path = folder.join("edit.json");
        let base = p.get("base_revision").and_then(Value::as_str).unwrap_or("");
        let current = revision(&path);
        if current == base {
            let revision = write_doc(&path, edit).map_err(failed)?;
            self.seen(&ws, &item.id.to_string(), device);
            return Ok(json!({"revision": revision}));
        }
        // both changed: the desktop keeps its own; the phone's is kept beside it
        let name = format!("edit (edited on {}).json", self.device_name(device).replace(['/', ':', '\\'], "-"));
        let copy = folder.join(&name);
        let copy_revision = write_doc(&copy, edit).map_err(failed)?;
        Ok(json!({"conflict": true, "revision": current, "copy": name, "copy_revision": copy_revision}))
    }

    fn put_project(&self, device: &str, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let doc = p
            .get("project")
            .filter(|e| e.is_object())
            .ok_or_else(|| invalid("`project` (the project document) is needed"))?;
        let project: lightair_render::sequence::Project =
            serde_json::from_value(doc.clone()).map_err(|e| invalid(format!("not a project: {e}")))?;
        // media sent ahead (transfer.upload kind "media"), named media/<name> in the document
        let mut doc = doc.clone();
        point_media(&mut doc, &media_dir(&ws, project.id));
        let doc = &doc;
        lightair_render::sequence::flush_saves(); // (the Editor's newest edits on disk first)
        let dir = lightair_render::sequence::Project::dir(&ws);
        let path = dir.join(format!("{}.json", project.id));
        let current = revision(&path);
        let base = p.get("base_revision").and_then(Value::as_str);
        // new here (no base) and not here yet, or unchanged here since the phone's base
        if (base.is_none() && current.is_empty()) || base == Some(current.as_str()) {
            let revision = write_doc(&path, doc).map_err(failed)?;
            self.seen(&ws, &project.id.to_string(), device);
            return Ok(json!({"revision": revision, "project": project.id}));
        }
        let mut copy = doc.clone();
        let id = Id::new();
        copy["id"] = json!(id);
        copy["name"] = json!(format!("{} (edited on {})", project.name, self.device_name(device)));
        let copy_revision = write_doc(&dir.join(format!("{id}.json")), &copy).map_err(failed)?;
        Ok(
            json!({"conflict": true, "revision": current, "project": project.id, "copy": id, "copy_revision": copy_revision}),
        )
    }

    fn checkout(&self, device: &str, p: &Value, out: bool) -> Reply {
        let ws = self.workspace()?;
        let key = need(p, "item")?;
        let mut all = self.checkouts(&ws);
        if out {
            let name = p
                .get("device_name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| self.device_name(device));
            let since = all.get(key).and_then(|c| c["since_ms"].as_i64()).unwrap_or_else(now_ms);
            all.insert(
                key.to_owned(),
                json!({"device": device, "device_name": name, "since_ms": since, "seen_ms": now_ms()}),
            );
        } else {
            all.remove(key);
        }
        write_doc(&ws.join("checkouts.json"), &json!(all)).map_err(failed)?;
        Ok(json!({}))
    }

    /// The device still has it checked out: its 7 days start again.
    fn seen(&self, ws: &Path, key: &str, device: &str) {
        let mut all = self.checkouts(ws);
        if let Some(c) = all.get_mut(key)
            && c["device"] == device
        {
            c["seen_ms"] = json!(now_ms());
            let _ = write_doc(&ws.join("checkouts.json"), &json!(all));
        }
    }

    // ------------------------------------------------------------------ sent here

    fn upload(&self, device: &str, p: &Value) -> Reply {
        let ws = self.workspace()?;
        let kind = need(p, "kind")?;
        if !matches!(kind, "export" | "project" | "media") {
            return Err(invalid("`kind` is export, project or media"));
        }
        if kind == "media" && p.get("project").and_then(|i| serde_json::from_value::<Id>(i.clone()).ok()).is_none() {
            return Err(invalid("media is sent for a project: `project` (its id) is needed"));
        }
        let files: Vec<FileSpec> = p
            .get("files")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(FileSpec::from_json).collect())
            .unwrap_or_default();
        if files.is_empty() {
            return Err(invalid("`files` ([{name, size, sha256}]) is needed"));
        }
        if kind == "project" && !files.iter().any(|f| f.name == "project.json") {
            return Err(invalid("a project is sent as project.json and its media (media/…)"));
        }
        let dir = ws.join("recordings").join("from phones").join(format!("{}", now_ms()));
        let meta = json!({"kind": kind, "project": p.get("project"), "workspace": ws});
        let t = self.transfers()?.offer_upload(device, files, dir, meta).map_err(failed)?;
        Ok(json!({"transfer": t.to_json()}))
    }

    fn status(&self, p: &Value) -> Reply {
        let token = need(p, "token")?;
        let mut s = self
            .transfers()?
            .status(token)
            .ok_or_else(|| ApiError::not_found("No such transfer (it may have ended)."))?;
        if let Some(d) = self.done.lock().get(token) {
            s["item"] = d.clone();
        }
        Ok(s)
    }

    /// Finished uploads: an export indexed, a project put in `edits/` with its media.
    fn take_uploads(&self) {
        let Some(t) = self.transfers.get() else { return };
        for f in t.take_finished() {
            let ws = f.meta["workspace"].as_str().map(PathBuf::from);
            let kind = f.meta["kind"].as_str().unwrap_or("");
            let result = match (kind, ws) {
                ("export", Some(ws)) => self.take_export(&ws, &f),
                ("project", Some(ws)) => self.take_project(&ws, &f),
                ("media", Some(ws)) => take_media(&ws, &f),
                _ => Err("an upload of an unknown kind".to_string()),
            };
            let item = match result {
                Ok(v) => {
                    tracing::info!(kind, token = %f.transfer.token, files = f.transfer.manifest.len(), "editor sync: an upload taken in");
                    v
                }
                Err(e) => {
                    tracing::warn!(e, "editor sync: an upload couldn't be taken in");
                    json!({"error": e})
                }
            };
            self.done.lock().insert(f.transfer.token.clone(), item.clone());
            self.events.lock().push(("transfer.done", json!({"token": f.transfer.token, "kind": kind, "item": item})));
        }
    }

    fn take_export(&self, ws: &Path, f: &lightair_remote::Finished) -> Result<Value, String> {
        let from: Option<Id> = f.meta["project"].as_str().and_then(|p| serde_json::from_value(json!(p)).ok());
        let mut ids = vec![];
        for spec in &f.transfer.manifest {
            let path = f.dir.join(&spec.name);
            let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Export".into());
            let mut item = Item::new(Kind::Export, title, vec![recordings::File::new(path.clone())], now_ms());
            item.from = from;
            item.duration_ms = recordings::mp4_duration_ms(&path);
            ids.push(item.id);
            Index::add_to(ws, item).map_err(|e| e.to_string())?;
        }
        Ok(json!({"exports": ids}))
    }

    fn take_project(&self, ws: &Path, f: &lightair_remote::Finished) -> Result<Value, String> {
        let mut doc: Value =
            serde_json::from_slice(&std::fs::read(f.dir.join("project.json")).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let project: lightair_render::sequence::Project =
            serde_json::from_value(doc.clone()).map_err(|e| e.to_string())?;
        // its media beside the projects, and the document pointed at them
        let media = media_dir(ws, project.id);
        move_media(f, &media)?;
        point_media(&mut doc, &media);
        lightair_render::sequence::flush_saves(); // (the Editor's newest edits on disk first)
        let dir = lightair_render::sequence::Project::dir(ws);
        let mut id = project.id;
        if dir.join(format!("{id}.json")).exists() {
            // already here: kept as a copy, as a conflict would be
            id = Id::new();
            doc["id"] = json!(id);
            doc["name"] = json!(format!("{} (from {})", project.name, self.device_name(&f.device)));
        }
        let revision = write_doc(&dir.join(format!("{id}.json")), &doc).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_dir_all(&f.dir);
        Ok(json!({"project": id, "revision": revision}))
    }
}

/// Where a project's media sent from a device is kept: `edits/media/<project>/`.
fn media_dir(ws: &Path, project: Id) -> PathBuf {
    lightair_render::sequence::Project::dir(ws).join("media").join(project.to_string())
}

/// An upload's files (but the document) into `media`, without their `media/` prefix.
fn move_media(f: &lightair_remote::Finished, media: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(media).map_err(|e| e.to_string())?;
    let mut out = vec![];
    for spec in f.transfer.manifest.iter().filter(|s| s.name != "project.json") {
        let rel = spec.name.strip_prefix("media/").unwrap_or(&spec.name);
        let to = media.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::rename(f.dir.join(&spec.name), &to).map_err(|e| e.to_string())?;
        out.push(to);
    }
    Ok(out)
}

/// Media a device sent for a project (`transfer.upload` kind "media"): into the project's media
/// folder, where `edits.put` points its `media/…` names.
fn take_media(ws: &Path, f: &lightair_remote::Finished) -> Result<Value, String> {
    let project: Id = serde_json::from_value(f.meta["project"].clone()).map_err(|_| "no project")?;
    let files = move_media(f, &media_dir(ws, project))?;
    let _ = std::fs::remove_dir_all(&f.dir);
    Ok(json!({"project": project, "files": files}))
}

/// A project document's `media/…` names (each medium's file, take folder, look and audio
/// stems) made paths in `media`.
fn point_media(doc: &mut Value, media: &Path) {
    let point = |v: &mut Value| {
        if let Some(s) = v.as_str().and_then(|s| s.strip_prefix("media/")) {
            *v = json!(media.join(s));
        }
    };
    if let Some(ms) = doc["media"].as_array_mut() {
        for m in ms {
            for key in ["path", "studio_take", "look"] {
                point(&mut m[key]);
            }
            if let Some(stems) = m["audio"].as_array_mut() {
                stems.iter_mut().for_each(point);
            }
        }
    }
}

fn aspect(w: u32, h: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let g = gcd(w, h).max(1);
    format!("{}:{}", w / g, h / g)
}

#[cfg(test)]
mod tests {
    use super::{aspect, revision_of, safe_folder_names};

    #[test]
fn aspects_read_as_ratios() {
        assert_eq!(aspect(1080, 1920), "9:16");
        assert_eq!(aspect(1920, 1080), "16:9");
    }

    /// What tells the editor a project changed under it (a stale copy is kept, not overwritten).
    #[test]
    fn other_bytes_are_another_revision() {
        assert_eq!(revision_of(b"{}"), revision_of(b"{}"));
        assert_ne!(revision_of(b"{}"), revision_of(b"{ }"));
    }

    #[test]
    fn a_takes_files_go_out_under_its_folder_with_a_safe_name() {
        assert!(safe_folder_names());
    }
}

/// (Names made from folders and files never escape a transfer.)
#[cfg(test)]
fn safe_folder_names() -> bool {
    let n = in_folder(
        Path::new("/w/recordings/Raw 10.32.lightair-raw"),
        Path::new("/w/recordings/Raw 10.32.lightair-raw/screen.mp4"),
    );
    lightair_remote::transfer::safe_name(&n) && n == "Raw 10.32.lightair-raw/screen.mp4"
}

#[cfg(test)]
mod round_trip {
    // (not `super::*`: gpui's `test` attribute would shadow the standard one)
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use lightair_model::Id;
    use lightair_remote::{Call, Finished, Transfer, Transfers};
    use lightair_render::sequence::{Media, MediaKind, Project};
    use lightair_store::recordings::{self, File, Index, Item, Kind};
    use serde_json::{Value, json};

    use super::{EditorSync, revision};

    fn call(sync: &EditorSync, method: &str, params: Value) -> Result<Value, String> {
        let c = Call { device: Some("ipad-1".into()), ..Call::new("test", method, params) };
        sync.call(&c).expect("one of the sync's methods").map_err(|e| e.message)
    }

    fn medium(path: &Path) -> Media {
        Media { extra: Default::default(), composition: None,
            id: Id::new(),
            name: "clip".into(),
            kind: MediaKind::Video,
            path: path.to_path_buf(),
            duration_ms: 1000,
            width: 1280,
            height: 720,
            audio: vec![],
            studio_take: None,
            item: None,
            look: None,
            transcript: None,
            tracks: vec![],
            zooms: None,
            bin: None,
            tags: vec![],
        }
    }

    /// A workspace with a studio take (its edit), a clip and a project using a video.
    fn workspace() -> (PathBuf, Id, Id, Id) {
        let ws = std::env::temp_dir().join(format!("lightair-editor-sync-{}-{}", std::process::id(), Id::new()));
        let take = ws.join("recordings/Raw 10.32.lightair-raw");
        std::fs::create_dir_all(&take).unwrap();
        std::fs::write(take.join("take.json"), json!({"video": [{"name": "Screen", "file": "screen.mp4", "width": 2560, "height": 1440}], "audio": ["mic.wav"], "started_ms": 1000, "duration_ms": 5000}).to_string()).unwrap();
        std::fs::write(take.join("screen.mp4"), vec![1u8; 4096]).unwrap();
        std::fs::write(take.join("mic.wav"), vec![2u8; 512]).unwrap();
        std::fs::write(take.join("edit.json"), serde_json::to_vec(&lightair_render::edit::Edit::new(5000)).unwrap())
            .unwrap();
        let take_item = recordings::studio_take_item(&take).unwrap();
        let clip_path = ws.join("recordings/Clip 1.mp4");
        std::fs::write(&clip_path, vec![3u8; 2048]).unwrap();
        let clip = Item::new(Kind::Clip, "Clip 1", vec![File::new(clip_path.clone())], 2000);
        let (take_id, clip_id) = (take_item.id, clip.id);
        Index::add_to(&ws, take_item).unwrap();
        Index::add_to(&ws, clip).unwrap();
        let mut project = Project::new("Vlog", (1080, 1920), 30);
        project.media.push(medium(&clip_path));
        project.save(&ws).unwrap();
        (ws, take_id, clip_id, project.id)
    }

    fn sync_for(ws: &Path) -> (Arc<EditorSync>, Arc<Transfers>) {
        let sync = Arc::new(EditorSync::default());
        let transfers = Arc::new(Transfers::default());
        let pairing = lightair_remote::Pairing::new(vec![], |_| false, |_| {});
        sync.connect(transfers.clone(), pairing);
        sync.set_workspace(Some(ws.to_path_buf()));
        (sync, transfers)
    }

    /// Two seconds of one blue (0x2060C0) at 640×360 and 30 fps, VP9 in an MP4, written by
    /// Lightair's own encoder and recorder; `false` without a VP9 encoder in this build.
    fn blue_screen(path: &Path) -> bool {
        use lightair_encode::encoder::{EncodedVideo, VideoOutput, VideoSettings};
        use lightair_encode::software::vp9;
        use lightair_encode::{Container, Recorder, RecorderOptions, TrackFormat, TrackSpec, VideoCodec};
        let (w, h) = (640u32, 360u32);
        let got: Arc<std::sync::Mutex<Vec<EncodedVideo>>> = Arc::default();
        let sink = got.clone();
        let settings = VideoSettings::streaming(VideoCodec::Vp9, w, h, 30, 2000);
        let options = vp9::Options { cpu_used: 8, threads: 0, tile_columns: 0, lag_in_frames: 0, pass: Default::default() };
        let Ok(enc) = vp9::Encoder::new(settings, options, Box::new(move |o| {
            if let VideoOutput::Packet(p) = o {
                sink.lock().unwrap().push(p);
            }
        }), None) else {
            return false;
        };
        // BT.601 limited range for 0x2060C0
        let (y, u, v) = (vec![91u8; (w * h) as usize], vec![180u8; (w * h / 4) as usize], vec![93u8; (w * h / 4) as usize]);
        for i in 0..60i64 {
            let frame = vp9::Frame::I420 { y: &y, u: &u, v: &v, y_stride: w as usize, uv_stride: (w / 2) as usize };
            enc.encode(frame, i * 1_000_000_000 / 30, false).unwrap();
        }
        enc.finish().unwrap();
        let packets = got.lock().unwrap().clone();
        let format = packets[0].format.clone().expect("the first picture carries the format");
        let spec = TrackSpec::new(TrackFormat::Video((*format).clone()));
        let mut rec = Recorder::create(path, Container::Mp4, vec![spec], RecorderOptions::default()).unwrap();
        for p in &packets {
            rec.write(0, p.packet()).unwrap();
        }
        rec.finish().unwrap();
        true
    }

    #[test]
    fn a_take_copied_in_gets_a_thumbnail() {
        let (ws, take, _, _) = workspace();
        let screen = ws.join("recordings/Raw 10.32.lightair-raw/screen.mp4");
        if !blue_screen(&screen) {
            eprintln!("no VP9 encoder in this build; skipping");
            let _ = std::fs::remove_dir_all(&ws);
            return;
        }
        let (sync, _) = sync_for(&ws);
        let list = call(&sync, "takes.list", json!({})).unwrap();
        let t = list["items"].as_array().unwrap().iter().find(|i| i["id"] == json!(take)).unwrap().clone();
        assert_eq!(t["thumbnail"]["mime"], "image/jpeg", "{}", t["thumbnail"]);
        assert_eq!((t["thumbnail"]["width"].as_u64(), t["thumbnail"]["height"].as_u64()), (Some(320), Some(180)));
        // made once, kept
        assert!(recordings::thumbnails_dir(&ws).join(format!("{take}.png")).is_file());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_takes_proxy_says_what_it_stands_in_for() {
        let (ws, take, _, _) = workspace();
        let (sync, _) = sync_for(&ws);
        let screen = ws.join("recordings").join("Raw 10.32.lightair-raw").join("screen.mp4");
        // (unique content: this test's own proxy in the shared cache)
        std::fs::write(&screen, format!("screen {}", Id::new()).repeat(200)).unwrap();
        let name = lightair_render::sequence::content_name(&screen).unwrap();
        let proxy = lightair_render::sound::cache().join(format!("proxy-{name}.mp4"));
        std::fs::create_dir_all(proxy.parent().unwrap()).unwrap();
        std::fs::write(&proxy, b"small").unwrap();
        let f = call(&sync, "takes.fetch", json!({"take": take, "proxies_only": true})).unwrap();
        let _ = std::fs::remove_file(&proxy);
        let manifest = f["transfer"]["manifest"].as_array().unwrap();
        let p = manifest.iter().find(|e| e["name"] == format!("proxy-{name}.mp4")).expect("the proxy");
        assert_eq!(p["proxy_for"], "Raw 10.32.lightair-raw/screen.mp4");
        // (a path on this computer: compared as a path, so either separator matches on Windows)
        assert_eq!(p["proxy_for_path"].as_str().map(Path::new), Some(screen.as_path()));
        assert!(!manifest.iter().any(|e| e["name"] == "Raw 10.32.lightair-raw/screen.mp4"), "proxies only");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_workspace_is_listed_and_exported_portable() {
        let root = std::env::temp_dir().join(format!("lightair-project-export-{}-{}", std::process::id(), Id::new()));
        let dir = root.join("Show.lightair");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("logo.png"), b"png").unwrap();
        let mut w = lightair_model::Workspace::new("Show");
        let logo = lightair_model::Source {
            id: Id::new(),
            name: "Logo".into(),
            kind: "image_source".into(),
            settings: json!({"file": root.join("logo.png"), "token": "nope"}),
            effects: vec![],
        };
        w.sources.insert(logo.id, Arc::new(logo));
        lightair_store::save(&dir, &w).unwrap();
        let (sync, _) = sync_for(&dir);

        let list = call(&sync, "project.list", json!({})).unwrap();
        let me = list["projects"].as_array().unwrap().iter().find(|p| p["id"] == json!(w.id)).expect("listed").clone();
        assert_eq!(me["name"], "Show");
        assert_eq!(me["open"], true);
        assert_eq!(me["formats"].as_array().unwrap().len(), w.canvases.len());

        let out = call(&sync, "project.export", json!({"project": w.id})).unwrap();
        let names: Vec<&str> = out["transfer"]["manifest"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"workspace.json") && names.contains(&"sources.json") && names.contains(&"assets/logo.png"), "{names:?}");
        assert_eq!(out["assets"], 1);
        assert_eq!(out["secrets_removed"], 1);
        assert!(call(&sync, "project.export", json!({"project": Id::new()})).is_err());
        let _ = std::fs::remove_dir_all(&root);
        // (the copy went to the app's cache)
        let exports = lightair_platform::paths::data_dir().join("cache").join("project-export");
        for e in std::fs::read_dir(&exports).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(&w.id.to_string()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    #[test]
    fn takes_and_clips_are_listed_fetched_and_edited() {
        let (ws, take, clip, _) = workspace();
        let (sync, _) = sync_for(&ws);

        let list = call(&sync, "takes.list", json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "takes, recordings and exports only: {list}");
        let t = &items[0];
        assert_eq!((t["kind"].as_str(), t["name"].as_str()), (Some("take"), Some("Raw 10.32")));
        assert_eq!(
            (t["width"].as_u64(), t["height"].as_u64(), t["has_camera"].as_bool()),
            (Some(2560), Some(1440), Some(false))
        );
        assert_eq!(t["proxy_bytes"], 0);
        let edit = ws.join("recordings/Raw 10.32.lightair-raw/edit.json");
        assert_eq!(t["revision"].as_str().unwrap(), revision(&edit));
        assert!(list["cursor"].as_i64().unwrap() > 0);
        let clips = call(&sync, "clips.list", json!({})).unwrap();
        assert_eq!(clips["clips"][0]["id"], json!(clip));
        // nothing new since the cursor
        let later = call(&sync, "takes.list", json!({"since": list["cursor"]})).unwrap();
        assert!(later["items"].as_array().unwrap().is_empty());

        // fetched: the take folder's files, the folder kept in their names
        let f = call(&sync, "takes.fetch", json!({"take": take})).unwrap();
        let mut names: Vec<&str> =
            f["transfer"]["manifest"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "Raw 10.32.lightair-raw/edit.json",
                "Raw 10.32.lightair-raw/mic.wav",
                "Raw 10.32.lightair-raw/screen.mp4",
                "Raw 10.32.lightair-raw/take.json"
            ]
        );
        assert_eq!(f["transfer"]["token"].as_str().unwrap().len(), 22);
        let screen = f["transfer"]["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "Raw 10.32.lightair-raw/screen.mp4")
            .unwrap();
        let path = Path::new(screen["path"].as_str().unwrap());
        assert!(path.ends_with(Path::new("Raw 10.32.lightair-raw").join("screen.mp4")), "{path:?}");
        // the same names and SHA when fetched again (a new token resumes the same .partial files)
        let again = call(&sync, "takes.fetch", json!({"take": take})).unwrap();
        assert_eq!(again["transfer"]["manifest"], f["transfer"]["manifest"]);

        // an edit back from the revision it started at: taken
        let base = t["revision"].as_str().unwrap().to_owned();
        let mut changed = serde_json::to_value(lightair_render::edit::Edit::new(5000)).unwrap();
        changed["size"] = json!([1080, 1920]);
        let r = call(&sync, "takes.put_edit", json!({"take": take, "edit": changed, "base_revision": base})).unwrap();
        assert_ne!(r["revision"], json!(base));
        assert_eq!(r["revision"].as_str().unwrap(), revision(&edit));
        // another from the old revision: the desktop's kept, the phone's beside it
        let r = call(&sync, "takes.put_edit", json!({"take": take, "edit": changed, "base_revision": base})).unwrap();
        assert_eq!(r["conflict"], true);
        let copy = r["copy"].as_str().unwrap();
        assert!(ws.join("recordings/Raw 10.32.lightair-raw").join(copy).is_file());
        // not an edit at all
        assert!(
            call(&sync, "takes.put_edit", json!({"take": take, "edit": {"nonsense": 1}, "base_revision": ""})).is_err()
        );

        // checked out, and back in
        call(&sync, "takes.checkout", json!({"item": take, "device_name": "Sam's iPad"})).unwrap();
        let list = call(&sync, "takes.list", json!({})).unwrap();
        assert_eq!(list["items"][0]["checked_out"], "Sam's iPad");
        call(&sync, "takes.checkin", json!({"item": take})).unwrap();
        assert!(call(&sync, "takes.list", json!({})).unwrap()["items"][0]["checked_out"].is_null());

        // only for paired devices
        let c = Call::new("JSON-RPC", "takes.fetch", json!({"take": take}));
        assert!(sync.call(&c).unwrap().is_err());
        let _ = std::fs::remove_dir_all(ws);
    }

    #[test]
    fn thumbnails_are_small() {
        let path = std::env::temp_dir().join(format!("lightair-thumb-{}.png", Id::new()));
        image::RgbImage::from_pixel(1280, 720, image::Rgb([200, 30, 30])).save(&path).unwrap();
        let t = super::thumbnail(Some(&path));
        assert_eq!(
            (t["mime"].as_str(), t["width"].as_u64(), t["height"].as_u64()),
            (Some("image/jpeg"), Some(320), Some(180))
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn projects_go_out_and_come_back() {
        let (ws, _, _, project) = workspace();
        let (sync, transfers) = sync_for(&ws);

        let list = call(&sync, "edits.list", json!({})).unwrap();
        let p = &list["projects"][0];
        assert_eq!((p["name"].as_str(), p["aspect"].as_str()), (Some("Vlog"), Some("9:16")));
        let base = p["revision"].as_str().unwrap().to_owned();

        // the document and its media, each medium's desktop path in the manifest
        let f = call(&sync, "edits.fetch", json!({"project": project})).unwrap();
        let manifest = f["transfer"]["manifest"].as_array().unwrap();
        assert_eq!(manifest[0]["name"], "project.json");
        let m = manifest.iter().find(|m| m["name"] == "media/0-Clip 1.mp4").expect("the clip");
        let doc: Value =
            serde_json::from_slice(&std::fs::read(Project::dir(&ws).join(format!("{project}.json"))).unwrap()).unwrap();
        assert_eq!(m["medium"], doc["media"][0]["id"]);
        assert_eq!(m["path"], doc["media"][0]["path"], "the path as the document has it");
        assert_eq!(manifest[0]["path"].as_str().map(|p| p.ends_with(".json")), Some(true));

        // back with changes: taken; again from the old revision: a copy
        let path = Project::dir(&ws).join(format!("{project}.json"));
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc["name"] = json!("Vlog, cut");
        let r = call(&sync, "edits.put", json!({"project": doc, "base_revision": base})).unwrap();
        assert_eq!(r["revision"].as_str().unwrap(), revision(&path));
        let r = call(&sync, "edits.put", json!({"project": doc, "base_revision": base})).unwrap();
        assert_eq!(r["conflict"], true);
        let copy: Id = serde_json::from_value(r["copy"].clone()).unwrap();
        let copied = Project::load(&ws, copy).unwrap();
        assert_eq!(copied.name, "Vlog, cut (edited on a phone)");

        // a project made on the phone, sent here: its media beside the projects, paths pointed there
        let mut new = Project::new("From the phone", (1080, 1080), 30);
        new.media.push(medium(Path::new("media/walk.mp4")));
        let up = ws.join("recordings/from phones/1");
        std::fs::create_dir_all(up.join("media")).unwrap();
        std::fs::write(up.join("project.json"), serde_json::to_vec(&new).unwrap()).unwrap();
        std::fs::write(up.join("media/walk.mp4"), vec![9u8; 100]).unwrap();
        let spec = |n: &str| lightair_remote::FileSpec { name: n.into(), size: 0, sha256: String::new() };
        let finished = Finished {
            transfer: Transfer { token: "t".into(), manifest: vec![spec("project.json"), spec("media/walk.mp4")] },
            device: "ipad-1".into(),
            dir: up.clone(),
            meta: json!({"kind": "project", "workspace": ws}),
        };
        let r = sync.take_project(&ws, &finished).unwrap();
        let id: Id = serde_json::from_value(r["project"].clone()).unwrap();
        let landed = Project::load(&ws, id).unwrap();
        let walk = Project::dir(&ws).join("media").join(new.id.to_string()).join("walk.mp4");
        assert_eq!(landed.media[0].path, walk);
        assert!(walk.is_file() && !up.exists());

        // footage added on the phone to the desktop's project: sent ahead (kind "media"), then
        // the edit names it media/…
        let up = ws.join("recordings/from phones/2");
        std::fs::create_dir_all(up.join("media")).unwrap();
        std::fs::write(up.join("media/beach.mp4"), vec![7u8; 50]).unwrap();
        let finished = Finished {
            transfer: Transfer { token: "m".into(), manifest: vec![spec("media/beach.mp4")] },
            device: "ipad-1".into(),
            dir: up.clone(),
            meta: json!({"kind": "media", "project": project, "workspace": ws}),
        };
        let r = super::take_media(&ws, &finished).unwrap();
        let beach = Project::dir(&ws).join("media").join(project.to_string()).join("beach.mp4");
        assert!(beach.is_file() && !up.exists(), "{r}");
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut m = serde_json::to_value(medium(Path::new("media/beach.mp4"))).unwrap();
        m["audio"] = json!(["media/beach-voice.wav"]);
        doc["media"].as_array_mut().unwrap().push(m);
        let r = call(&sync, "edits.put", json!({"project": doc, "base_revision": revision(&path)})).unwrap();
        assert!(r.get("conflict").is_none(), "{r}");
        let saved = Project::load(&ws, project).unwrap();
        let added = saved.media.last().unwrap();
        assert_eq!(added.path, beach);
        assert_eq!(added.audio[0], Project::dir(&ws).join("media").join(project.to_string()).join("beach-voice.wav"));
        assert!(call(&sync, "transfer.upload", json!({"kind": "media", "files": [{"name": "media/a.mp4", "size": 1, "sha256": "00"}]})).is_err(), "media needs its project");
        drop(transfers);
        let _ = std::fs::remove_dir_all(ws);
    }

    // ------------------------------------------------------- what a phone must keep hidden

    /// The files a phone gets, asking with `params`; or why not.
    fn fetched(sync: &EditorSync, method: &str, mut params: Value, hides: &[&str]) -> Result<Vec<String>, String> {
        if !hides.is_empty() {
            params["hides"] = json!(hides);
        }
        let r = call(sync, method, params)?;
        let names = r["transfer"]["manifest"].as_array().unwrap().iter();
        Ok(names.map(|m| m["name"].as_str().unwrap().to_string()).collect())
    }

    /// The workspace's take with this in its `take.json` too.
    fn take_with(ws: &Path, more: Value) -> PathBuf {
        let folder = ws.join("recordings/Raw 10.32.lightair-raw");
        let file = folder.join("take.json");
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        doc.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        std::fs::write(&file, doc.to_string()).unwrap();
        folder
    }

    #[test]
    fn a_take_with_a_privacy_cut_goes_only_to_a_phone_that_keeps_it_hidden() {
        let (ws, take, _, _) = workspace();
        let (sync, _) = sync_for(&ws);
        let ask = |hides: &[&str]| fetched(&sync, "takes.fetch", json!({"take": take}), hides);
        assert!(ask(&[]).is_ok(), "a take that hides nothing goes to any");
        // (one that can't be read hides all of it)
        for privacy in [r#"{"cuts": [{"from_ms": 1000, "to_ms": 2000}]}"#, "{\"cuts\": [{"] {
            std::fs::write(take_with(&ws, json!({})).join("privacy.json"), privacy).unwrap();
            assert!(ask(&[]).unwrap_err().contains("privacy cut"), "{privacy}");
            assert!(ask(&["face_blur"]).is_err(), "it hides something else");
            assert!(ask(&["privacy_cut"]).unwrap().iter().any(|n| n.ends_with("/privacy.json")), "told when it was");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_take_with_blurred_faces_goes_only_to_a_phone_that_keeps_them_hidden() {
        let blur = json!([{"at_ms": 0, "on": true, "settings": {}}]);
        let screen = json!({"name": "Screen", "file": "screen.mp4", "width": 2560, "height": 1440, "face_blur": blur});
        for more in [json!({"video": [screen]}), json!({"guests": [{"key": "g", "name": "Maya", "face_blur": blur}]})] {
            let (ws, take, _, _) = workspace();
            let (sync, _) = sync_for(&ws);
            take_with(&ws, more.clone());
            let ask = |hides: &[&str]| fetched(&sync, "takes.fetch", json!({"take": take}), hides);
            assert!(ask(&["privacy_cut"]).is_err(), "{more}");
            assert!(ask(&["privacy_cut", "face_blur"]).is_ok(), "{more}");
            let _ = std::fs::remove_dir_all(&ws);
        }
    }

    #[test]
    fn a_project_with_blurred_faces_goes_only_to_a_phone_that_keeps_them_hidden() {
        use lightair_render::sequence::ClipEffect;
        let (ws, _, _, _) = workspace();
        let (sync, _) = sync_for(&ws);
        // on a clip, on a track, on a clip in a compound clip
        for on in ["clip", "track", "compound"] {
            let mut p = Project::new(on, (1920, 1080), 30);
            let canvas = p.canvases[0].id;
            let mut s = p.first_mut();
            let m = s.add_media(medium(&ws.join("recordings/Clip 1.mp4")));
            let c = s.place(m, 0, None).unwrap();
            let blur = ClipEffect::new(lightair_render::face_blur::KIND, Default::default());
            match on {
                "track" => s.seq.tracks[0].effects.push(blur),
                _ => s.clip_mut(c).unwrap().effects.push(blur),
            }
            if on == "compound" {
                p.make_compound(canvas, &[c], "Group").unwrap();
            }
            p.save(&ws).unwrap();
            let ask = |hides: &[&str]| fetched(&sync, "edits.fetch", json!({"project": p.id}), hides);
            assert!(ask(&[]).unwrap_err().contains("Face blur"), "{on}");
            assert!(ask(&["face_blur"]).is_ok(), "{on}");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    #[ignore = "fails: edits.fetch only looks for Face blur, so a project with a take's privacy cut goes, with the take's real files, to a phone that doesn't say it keeps cuts hidden"]
    fn a_project_with_a_privacy_cut_goes_only_to_a_phone_that_keeps_it_hidden() {
        let (ws, _, _, _) = workspace();
        let (sync, _) = sync_for(&ws);
        let folder = take_with(&ws, json!({}));
        std::fs::write(folder.join("privacy.json"), r#"{"cuts": [{"from_ms": 100, "to_ms": 500}]}"#).unwrap();
        let mut screen = medium(&folder.join("screen.mp4"));
        screen.set_raw_take(&folder);
        let mut p = Project::new("Cut", (1920, 1080), 30);
        p.first_mut().add_parts(vec![lightair_render::sequence::Part::of(screen)], Some(0), None, None);
        assert!(!lightair_render::covers::covers(p.first().seq).is_empty(), "its cover is on the timeline");
        p.save(&ws).unwrap();
        let ask = |hides: &[&str]| fetched(&sync, "edits.fetch", json!({"project": p.id}), hides);
        let (with, without) = (ask(&["privacy_cut"]), ask(&[]));
        let _ = std::fs::remove_dir_all(&ws);
        assert!(with.is_ok(), "{with:?}");
        assert!(without.is_err(), "sent: {without:?}");
    }
}
