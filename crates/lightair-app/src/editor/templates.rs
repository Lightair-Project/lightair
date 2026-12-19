//! Project templates: a project saved as a template (its canvases, clips, variables and the
//! compositions it uses) in the workspace's `templates/`, opened as a fresh copy.

use std::path::{Path, PathBuf};

use lightair_model::Id;
use lightair_render::sequence::Project;
use serde_json::{Value, json};

/// The workspace's templates folder.
pub fn dir(workspace: &Path) -> PathBuf {
    workspace.join("templates")
}

/// Every template: id, name, size, canvases, variables.
pub fn list(workspace: &Path) -> Vec<Value> {
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir(workspace))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let p: Project = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            let first = p.canvases.first();
            Some((
                p.name.to_lowercase(),
                json!({
                    "id": p.id,
                    "name": p.name,
                    "size": first.map(|c| [c.sequence.size.0, c.sequence.size.1]),
                    "canvases": p.canvases.len(),
                    "variables": p.variables.iter().map(|v| json!({"name": v.name, "label": v.label, "default": v.default})).collect::<Vec<_>>(),
                }),
            ))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, v)| v).collect()
}

/// `project` saved as a template called `name` (a copy with its own id); the template's id.
pub fn save(workspace: &Path, project: &Project, name: &str) -> std::io::Result<Id> {
    let mut t = project.clone();
    t.id = Id::new();
    t.name = name.to_string();
    let d = dir(workspace);
    std::fs::create_dir_all(&d)?;
    let bytes = serde_json::to_vec_pretty(&t).map_err(std::io::Error::other)?;
    std::fs::write(d.join(format!("{}.json", t.id)), bytes)?;
    Ok(t.id)
}

/// The template named `key` (its id or name) as a new project called `name`, saved in the
/// workspace: its id.
pub fn instantiate(workspace: &Path, key: &str, name: Option<&str>) -> Result<Id, String> {
    let d = dir(workspace);
    let found = std::fs::read_dir(&d)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| serde_json::from_slice::<Project>(&std::fs::read(e.path()).ok()?).ok())
        .find(|p| p.id.to_string() == key || p.name.eq_ignore_ascii_case(key))
        .ok_or_else(|| format!("no template {key} (editor.templates.list)"))?;
    let mut p = found;
    p.id = Id::new();
    if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
        p.name = n.trim().to_string();
    }
    p.save(workspace).map_err(|e| e.to_string())?;
    Ok(p.id)
}
