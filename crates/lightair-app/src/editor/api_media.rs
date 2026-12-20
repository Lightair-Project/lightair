//! The Media panel's work over the Remote API (docs/plans/editor-media.md): proxies on demand,
//! Collect files, versions and the playback quality, answered by the window's side.

use lightair_render::media_facts::{PlaybackQuality, ProxyFormat, ProxySize};
use serde_json::{Value, json};

use super::api::Refusal;
use super::*;

fn text<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

impl EditSession {
    /// `editor.proxies.make`, `editor.proxies.status`, `editor.collect.start`,
    /// `editor.collect.status`, `editor.versions.list`, `.save`, `.restore`,
    /// `editor.playback.quality`, `editor.playback.status`.
    pub(super) fn media_api(&mut self, method: &str, p: &Value, cx: &mut Context<Self>) -> Result<Value, Refusal> {
        if self.project.is_none() {
            return Err(Refusal::State("no project is open".into()));
        }
        match method {
            // size: quarter|half|720|540; scope: all|large (or `media`: ids or names); format: h264|hevc|prores; use: bool
            "editor.proxies.make" => {
                let size = match text(p, "size").unwrap_or("half") {
                    "quarter" => ProxySize::Quarter,
                    "half" => ProxySize::Half,
                    "720" => ProxySize::P720,
                    "540" => ProxySize::P540,
                    o => return Err(Refusal::Invalid(format!("size is quarter, half, 720 or 540, not {o}"))),
                };
                let format = match text(p, "format").unwrap_or("hevc") {
                    "h264" => ProxyFormat::H264,
                    "hevc" => ProxyFormat::Hevc,
                    "prores" if cfg!(target_os = "macos") => ProxyFormat::ProRes,
                    o => return Err(Refusal::Invalid(format!("format is h264, hevc or prores (macOS), not {o}"))),
                };
                let ids: Vec<Id> = match p.get("media").and_then(Value::as_array) {
                    Some(list) => {
                        let pr = self.project.as_ref().expect("checked");
                        let mut out = Vec::new();
                        for k in list.iter().filter_map(Value::as_str) {
                            let m = pr.media.iter().find(|m| m.id.to_string() == k).or_else(|| pr.media.iter().find(|m| m.name.eq_ignore_ascii_case(k)));
                            out.push(m.map(|m| m.id).ok_or_else(|| Refusal::NotFound(format!("no medium {k}")))?);
                        }
                        out
                    }
                    None => {
                        let pr = self.project.as_ref().expect("checked");
                        let large = text(p, "scope") == Some("large");
                        pr.media.iter().filter(|m| m.kind == MediaKind::Video && (!large || m.width > 1920 || m.height > 1080)).map(|m| m.id).collect()
                    }
                };
                let n = self.proxies_for(ids, size, format, p.get("use").and_then(Value::as_bool), cx);
                Ok(json!({"started": n > 0, "clips": n}))
            }
            "editor.proxies.status" => Ok(self.proxies_status()),
            "editor.collect.start" => {
                let dest = text(p, "dest").map(PathBuf::from);
                let all = text(p, "include") == Some("all");
                let relink = p.get("relink").and_then(Value::as_bool).unwrap_or(true);
                self.collect_api(dest, all, relink, cx).map_err(Refusal::State)?;
                Ok(json!({"started": true}))
            }
            "editor.collect.status" => Ok(self.collect_status()),
            "editor.versions.list" => Ok(self.versions_json()),
            "editor.versions.save" => {
                let name = text(p, "name").unwrap_or("").to_string();
                self.version_api_save(&name, cx).map_err(Refusal::State)?;
                Ok(self.versions_json())
            }
            "editor.versions.restore" => {
                let file = text(p, "version").ok_or_else(|| Refusal::Invalid("`version` is needed (editor.versions.list)".into()))?;
                self.version_api_restore(file, cx).map_err(Refusal::NotFound)?;
                Ok(json!({}))
            }
            // quality: auto|full|half|quarter (leave out to read it)
            "editor.playback.quality" => {
                if let Some(q) = text(p, "quality") {
                    let q = match q {
                        "auto" => PlaybackQuality::Auto,
                        "full" => PlaybackQuality::Full,
                        "half" => PlaybackQuality::Half,
                        "quarter" => PlaybackQuality::Quarter,
                        o => return Err(Refusal::Invalid(format!("quality is auto, full, half or quarter, not {o}"))),
                    };
                    self.set_quality(q, cx);
                }
                Ok(json!({"quality": self.quality().label().to_lowercase(), "scale": self.quality_scale()}))
            }
            "editor.playback.status" => Ok(json!({"playing": self.playing.is_some(), "dropped": self.playback.dropped, "quality": self.quality().label().to_lowercase()})),
            _ => Err(Refusal::Invalid(format!("unknown method {method}"))),
        }
    }
}
