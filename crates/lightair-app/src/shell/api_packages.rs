//! Remote API methods for packages and plugins (docs/mcp.md §5, "Plugins and packages"):
//! `packages.*` and the `plugins.*` the helpers' host doesn't answer itself.
//!
//! What stays with the person: granting permissions, adding a catalog and installing what a
//! catalog withdrew. A package that asks for anything only ever opens Lightair's install screen.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use gpui_kit::{Context, Window};
use lightair_model::{Id, Workspace};
use lightair_packages::{Installed, Kind, PackageId};
use lightair_remote::{ApiError, Call, Reply};
use serde_json::{Map, Value, json};

use super::StudioWindow;
use super::remote::{need, text};
use crate::catalogs;
use crate::helpers_host as hh;
use crate::packages as pk;

/// The answer when the install screen opens instead of installing.
const PENDING: &str = "Lightair's install screen is open for the person to decide";

/// Files read off the main thread that ask for permissions: (path, package id), so the main
/// thread's answer can name the package it opens the install screen for.
static ASKING: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// Methods answered on the server's thread (they wait on the network or a helper), before the
/// main thread is asked: `None` for anything else.
pub(super) fn off_thread(call: &Call) -> Option<Reply> {
    let p = &call.params;
    match call.method.as_str() {
        "packages.search" => Some(search(p)),
        "packages.updates" => Some(Ok(updates())),
        // installs what asks for nothing here; `None` sends the rest to the install screen
        "packages.install" => install_now(p),
        _ => plugins(&call.method, p),
    }
}

impl StudioWindow {
    /// One of these methods' answer on the main thread, or `None` (not one of them).
    pub(super) fn packages_api(&mut self, call: &Call, cx: &mut Context<Self>) -> Option<Reply> {
        let p = &call.params;
        Some(match call.method.as_str() {
            "packages.list" => Ok(self.packages_list(cx)),
            "packages.search" => search(p),
            "packages.updates" => Ok(updates()),
            "packages.install" => self.install_screen(p, cx),
            "packages.remove" => self.remove_package(p, cx),
            m => return plugins(m, p),
        })
    }

    /// `packages.list`: each installed package's newest version, where it's from, what it may do,
    /// what's wrong with it, and the widgets it adds.
    fn packages_list(&self, cx: &mut Context<Self>) -> Value {
        let used = pk::used_by(self.studio.read(cx).workspace());
        let widgets = pk::widgets();
        let list: Vec<Value> = pk::by_package()
            .iter()
            .map(|versions| {
                let i = &versions[0];
                let m = &i.manifest;
                let ws: Vec<Value> = widgets
                    .iter()
                    .filter(|w| &w.id == i.id() && w.overlay.is_none())
                    .map(|w| json!({"name": w.name, "folder": w.dir.file_name().map(|f| f.to_string_lossy().into_owned())}))
                    .collect();
                let granted = pk::granted_permissions(i);
                let declined: Vec<&String> = m.permissions.iter().filter(|q| !granted.contains(q)).collect();
                let may_ask: Vec<&String> = m.optional_permissions.iter().filter(|q| !granted.contains(q)).collect();
                let revoked = catalogs::revoked_reason(i.id().as_str(), i.version());
                let mut problems = pk::problems(i);
                if let Some(why) = &revoked {
                    problems.insert(0, format!("Withdrawn and switched off: {why}"));
                }
                let kinds: Vec<String> = m.counts().iter().map(|(k, _)| k.as_str().to_string()).collect();
                json!({
                    "id": i.id().as_str(),
                    "name": m.name,
                    "version": i.version().to_string(),
                    "other_versions": versions[1..].iter().map(|v| v.version().to_string()).collect::<Vec<_>>(),
                    "kind": kinds.first(),
                    "kinds": kinds,
                    "summary": m.summary(),
                    "origin": catalogs::origin_word(i),
                    "source": pk::source_label(&i.record.source),
                    "permissions": {"granted": granted, "declined": declined, "may_ask": may_ask},
                    "problems": problems,
                    "revoked": revoked.is_some(),
                    "in_show": used.contains_key(i.id()),
                    "widgets": ws,
                })
            })
            .collect();
        json!({"packages": list})
    }

    /// `packages.install` on the main thread: what asks for permissions (or anything not
    /// installed off the main thread) gets Lightair's install screen, where the person decides.
    fn install_screen(&mut self, p: &Value, cx: &mut Context<Self>) -> Reply {
        if let Some(file) = text(p, "file") {
            let path = PathBuf::from(file);
            if !pk::is_package_path(&path) {
                return Err(ApiError::invalid(format!(
                    "{file} isn't a Lightair package (.airpkg, a package folder or .lwidget)"
                )));
            }
            let id = {
                let mut asking = ASKING.lock().unwrap_or_else(|e| e.into_inner());
                asking.iter().position(|(p, _)| *p == path).map(|n| asking.remove(n).1)
            };
            self.on_window(cx, move |w, window, cx| w.install_package_paths(vec![path], window, cx))?;
            return Ok(json!({"pending": true, "id": id, "message": PENDING}));
        }
        let id = need(p, "id")?.to_string();
        let catalog = catalog_for(p, &id)?;
        let version = text(p, "version").map(str::to_string);
        let reply = json!({"pending": true, "id": id, "message": PENDING});
        self.on_window(cx, move |w, window, cx| {
            w.show_packages_panel(window, cx);
            w.install_from_catalog(Some(catalog), id, version, false, window, cx);
        })?;
        Ok(reply)
    }

    /// `packages.remove`: one version or every version; refused while the open show uses it,
    /// unless `force`.
    fn remove_package(&mut self, p: &Value, cx: &mut Context<Self>) -> Reply {
        let versions = installed(need(p, "package")?)?;
        let id = versions[0].id().clone();
        let name = versions[0].manifest.name.clone();
        let version = match text(p, "version") {
            Some(v) => {
                let v = semver::Version::parse(v).map_err(|e| ApiError::invalid(format!("`version`: {e}")))?;
                if !versions.iter().any(|i| *i.version() == v) {
                    return Err(ApiError::not_found(format!("{name} {v} isn't installed")));
                }
                Some(v)
            }
            None => None,
        };
        if p.get("force").and_then(Value::as_bool) != Some(true) {
            let w = self.studio.read(cx).workspace().clone();
            let used = pk::used_by(&w);
            let in_use = match (used.get(&id), &version) {
                (None, _) => false,
                // one version: only when it's the one the show uses
                (Some(Some(u)), Some(v)) => u == v,
                _ => true,
            };
            if in_use {
                return Err(ApiError::state(format!(
                    "This show uses {name} ({}): what comes from it would be missing. Pass `force` to remove it anyway",
                    users(&w, &id)
                )));
            }
        }
        pk::remove(&id, version.as_ref()).map_err(ApiError::failed)?;
        Ok(json!({"removed": true}))
    }

    /// Runs `f` with the main window, once this call's update is over (the install screen is a
    /// prompt on it).
    fn on_window(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Result<(), ApiError> {
        let main = self.main_window.ok_or_else(|| ApiError::state("Lightair's window isn't open"))?;
        let me = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, window, cx| {
                let _ = me.update(cx, |w, cx| f(w, window, cx));
            });
        });
        Ok(())
    }
}

// ------------------------------------------------------------ installed packages

/// An installed package's versions, newest first, by id or name.
fn installed(key: &str) -> Result<Vec<Installed>, ApiError> {
    let all = pk::by_package();
    let lower = key.to_lowercase();
    let found = all
        .iter()
        .position(|v| v[0].id().as_str() == key)
        .or_else(|| all.iter().position(|v| v[0].manifest.name.to_lowercase() == lower));
    found.map(|n| all[n].clone()).ok_or_else(|| ApiError::not_found(format!("no package {key} is installed")))
}

/// What in the show comes from `id`: its objects (by scene) and scenes' own media, a few named.
fn users(w: &Workspace, id: &PackageId) -> String {
    let uses = |v: serde_json::Result<Value>| v.ok().is_some_and(|v| pk::used_in(&v).contains_key(id));
    let sources: BTreeSet<Id> =
        w.sources.values().filter(|s| uses(serde_json::to_value(&***s))).map(|s| s.id).collect();
    let mut names = Vec::new();
    for scene in &w.scenes {
        for o in &scene.objects {
            if o.source.is_some_and(|s| sources.contains(&s)) {
                names.push(format!("{} in {}", o.name, scene.name));
            }
        }
        // objects point at sources by id: the scene itself names its stinger or transition
        if uses(serde_json::to_value(&**scene)) {
            names.push(format!("the scene {}", scene.name));
        }
    }
    match names.len() {
        0 => "its settings".into(),
        n if n > 8 => format!("{} and {} more", names[..8].join(", "), n - 8),
        _ => names.join(", "),
    }
}

// ------------------------------------------------------------ catalogs

/// The catalog to install `id` from: the one named (it must be added already: adding a catalog
/// is the person's), else the first that lists it, Lightair's first.
fn catalog_for(p: &Value, id: &str) -> Result<String, ApiError> {
    if let Some(c) = text(p, "catalog") {
        let want = c.trim_end_matches('/');
        return catalogs::catalogs()
            .into_iter()
            .find(|k| k.url.trim_end_matches('/') == want || k.name.eq_ignore_ascii_case(c))
            .map(|k| k.url)
            .ok_or_else(|| {
                ApiError::not_found(format!(
                    "{c} isn't a catalog added in Lightair: the person adds catalogs in the Plugins panel"
                ))
            });
    }
    catalogs::offers()
        .into_iter()
        .find(|o| o.id == id)
        .map(|o| o.catalog_url)
        .ok_or_else(|| ApiError::not_found(format!("{id} isn't in any catalog Lightair knows")))
}

/// Whether a listing's kinds match `kind` ("widget" or "widgets"; "script" for a script's kind).
fn kind_matches(kinds: &[String], kind: &str) -> bool {
    let want = kind.trim().to_lowercase();
    let want = if want == "script" || want == "scripts" { "extension".to_string() } else { want };
    kinds.iter().any(|k| {
        let k = k.to_lowercase();
        k == want || format!("{k}s") == want
    })
}

/// `packages.search`: what the catalogs offer (Lightair's and the community ones added), newest
/// version each, with what it asks for. Withdrawn ones are left out.
fn search(p: &Value) -> Reply {
    const MOST: usize = 50;
    let query = text(p, "query").map(str::to_lowercase);
    let kind = text(p, "kind");
    let catalog = text(p, "catalog").map(|c| c.trim_end_matches('/').to_lowercase());
    let installed = pk::by_package();
    let mut results = Vec::new();
    let mut more = false;
    for o in catalogs::offers() {
        let l = &o.listing;
        if let Some(q) = &query
            && ![&o.id, &l.name, &l.summary, &l.description, &l.publisher]
                .iter()
                .any(|t| t.to_lowercase().contains(q.as_str()))
        {
            continue;
        }
        if kind.is_some_and(|k| !kind_matches(&l.kinds, k)) {
            continue;
        }
        if let Some(c) = &catalog
            && o.catalog_url.trim_end_matches('/').to_lowercase() != *c
            && o.catalog_name.to_lowercase() != *c
        {
            continue;
        }
        let Ok(asked) = catalogs::asked(&o.catalog_url, &o.id, None) else { continue };
        if asked.revoked.is_some() {
            continue;
        }
        if results.len() == MOST {
            more = true;
            break;
        }
        let have = installed.iter().find(|v| v[0].id().as_str() == o.id).map(|v| v[0].version().to_string());
        results.push(json!({
            "id": o.id,
            "name": l.name,
            "kind": l.kinds.first(),
            "kinds": l.kinds,
            "catalog": o.catalog_name,
            "catalog_url": o.catalog_url,
            "lightair": o.lightair,
            "version": asked.version,
            "summary": l.summary,
            "description": l.description,
            "publisher": l.publisher,
            "permissions": asked.permissions,
            "optional_permissions": asked.optional_permissions,
            "full_access": asked.full_access,
            "installed": have,
        }));
    }
    Ok(json!({"results": results, "more": more}))
}

/// `packages.updates`: newer versions of installed packages, in the catalogs they came from.
fn updates() -> Value {
    let list: Vec<Value> = catalogs::updates()
        .into_iter()
        .map(|u| {
            json!({
                "id": u.id,
                "name": u.name,
                "installed": u.installed.to_string(),
                "newest": u.newer,
                "catalog": u.catalog_name,
                "catalog_url": u.catalog_url,
                "added_permissions": u.added_permissions,
            })
        })
        .collect();
    json!({"updates": list})
}

/// `packages.install` off the main thread: a file, folder or catalog version that asks for
/// nothing is installed now; one that asks goes on to the main thread (`None`), which opens the
/// install screen.
fn install_now(p: &Value) -> Option<Reply> {
    if let Some(file) = text(p, "file") {
        let path = Path::new(file);
        if !pk::is_package_path(path) {
            return Some(Err(ApiError::invalid(format!(
                "{file} isn't a Lightair package (.airpkg, a package folder or .lwidget)"
            ))));
        }
        let prepared = match pk::prepare(path) {
            Ok(prepared) => prepared,
            Err(e) => return Some(Err(ApiError::failed(e))),
        };
        if prepared.full_access || !prepared.permissions.is_empty() || !prepared.optional_permissions.is_empty() {
            let mut asking = ASKING.lock().unwrap_or_else(|e| e.into_inner());
            asking.retain(|(p, _)| p != path);
            asking.push((path.to_path_buf(), prepared.id.clone()));
            prepared.discard();
            return None;
        }
        let (id, version) = (prepared.id.clone(), prepared.version.clone());
        return Some(
            pk::install(prepared)
                .map_err(ApiError::failed)
                .map(|done| json!({"id": id, "version": version, "already": done.already_installed})),
        );
    }
    let Some(id) = text(p, "id") else {
        return Some(Err(ApiError::invalid("`file` or `id` is needed")));
    };
    let catalog = match catalog_for(p, id) {
        Ok(c) => c,
        Err(e) => return Some(Err(e)),
    };
    let asked = match catalogs::asked(&catalog, id, text(p, "version")) {
        Ok(a) => a,
        Err(e) => return Some(Err(ApiError::not_found(e))),
    };
    if let Some(why) = asked.revoked {
        return Some(Err(ApiError::state(format!(
            "{id} {} was withdrawn: {why}. Lightair doesn't install it",
            asked.version
        ))));
    }
    if asked.asks() {
        return None;
    }
    let prepared = match catalogs::prepare(&catalog, id, Some(&asked.version)) {
        Ok(prepared) => prepared,
        Err(e) => return Some(Err(ApiError::failed(e))),
    };
    if prepared.full_access || !prepared.permissions.is_empty() || !prepared.optional_permissions.is_empty() {
        prepared.discard();
        return None;
    }
    let version = prepared.version.clone();
    if prepared.already {
        prepared.discard();
        return Some(Ok(json!({"id": id, "version": version, "already": true})));
    }
    Some(
        pk::install(prepared)
            .map_err(ApiError::failed)
            .map(|_| json!({"id": id, "version": version, "already": false})),
    )
}

// ------------------------------------------------------------ plugins

/// An installed helper or script (not PiAir, which is the co-host's): its id.
fn plugin(p: &Value) -> Result<(String, bool), ApiError> {
    let versions = installed(need(p, "package")?)?;
    let i = &versions[0];
    let id = i.id().as_str().to_string();
    let script = i.manifest.contents.iter().any(|c| c.kind == Kind::Extension);
    if !script && !i.manifest.contents.iter().any(|c| c.kind == Kind::Helper) {
        return Err(ApiError::invalid(format!("{} isn't a plugin (a helper or a script)", i.manifest.name)));
    }
    if id == crate::piair::proc::PACKAGE {
        return Err(ApiError::invalid("PiAir is the co-host: use the piair methods"));
    }
    Ok((id, script))
}

/// `plugins.enable`, `plugins.restart` and `plugins.settings.get`/`set`.
fn plugins(method: &str, p: &Value) -> Option<Reply> {
    Some(match method {
        "plugins.enable" => (|| -> Reply {
            let (id, _) = plugin(p)?;
            let on = p
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| ApiError::invalid("`enabled` (true or false) is needed"))?;
            hh::set_enabled(&id, on);
            Ok(json!({"enabled": on}))
        })(),
        "plugins.restart" => (|| -> Reply {
            let (id, script) = plugin(p)?;
            if script {
                crate::scripts_host::start_again(&id);
            } else {
                hh::restart(&id);
            }
            Ok(json!({"restarted": true}))
        })(),
        "plugins.settings.get" => (|| -> Reply {
            let (id, _) = plugin(p)?;
            let Some(declared) = hh::declared(&id) else {
                return Ok(
                    json!({"settings": [], "known": false, "message": "It says what settings it has once it's running"}),
                );
            };
            let values = hh::setting_values(&id);
            let list: Vec<Value> = declared
                .settings
                .iter()
                .filter(|s| !s.is_secret())
                .map(|s| {
                    let mut out = json!({
                        "key": s.key, "label": s.label, "type": s.kind,
                        "value": values.get(&s.key).cloned().unwrap_or_else(|| s.default.clone()),
                    });
                    if !s.options.is_empty() {
                        out["options"] = json!(s.options);
                    }
                    out
                })
                .collect();
            Ok(json!({"settings": list, "known": true}))
        })(),
        "plugins.settings.set" => (|| -> Reply {
            let (id, _) = plugin(p)?;
            let values: &Map<String, Value> = p
                .get("values")
                .and_then(Value::as_object)
                .ok_or_else(|| ApiError::invalid("`values` ({key: value}) is needed"))?;
            let declared =
                hh::declared(&id).ok_or_else(|| ApiError::state("Its settings aren't known until it's running"))?;
            // every value checked before any is set
            for (key, value) in values {
                let s = declared
                    .settings
                    .iter()
                    .find(|s| &s.key == key)
                    .ok_or_else(|| ApiError::invalid(format!("it has no setting {key}")))?;
                if s.is_secret() {
                    return Err(ApiError::state(format!(
                        "{} is secret: the person sets it in the Plugins panel",
                        s.label
                    )));
                }
                let fits = match s.kind.as_str() {
                    "toggle" => value.is_boolean(),
                    "number" => value.is_number(),
                    "choice" => value.as_str().is_some_and(|v| s.options.iter().any(|o| o == v)),
                    _ => value.is_string(),
                };
                if !fits {
                    let wants = match s.kind.as_str() {
                        "toggle" => "true or false".to_string(),
                        "number" => "a number".to_string(),
                        "choice" => format!("one of {}", s.options.join(", ")),
                        _ => "text".to_string(),
                    };
                    return Err(ApiError::invalid(format!("{key} takes {wants}")));
                }
            }
            for (key, value) in values {
                hh::set_setting(&id, key, value.clone());
            }
            Ok(json!({}))
        })(),
        _ => return None,
    })
}
