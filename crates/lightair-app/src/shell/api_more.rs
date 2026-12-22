//! Remote API methods for avatars, the AI co-host, the screen zoom, Record's Raw switch and the
//! document commands' list (docs/mcp.md §5): `record.raw`, `avatar.*`, `cohost.*`, `screen.zoom_to`, `screen.zoom_release`,
//! `commands.list`.

use std::time::Duration;

use lightair_host::avatar::KIND as AVATAR;
use lightair_model::{Command, Id, Source};
use lightair_remote::{ApiError, Call, Reply};
use serde_json::{Value, json};

use super::StudioWindow;
use super::cohost::{active_cohost, live_cohosts};
use super::remote::{num, pick, source_by, text};
use crate::gpui::Context;
use crate::piair::{COHOST, is_cohost};

impl StudioWindow {
    /// One of these methods' answer, or `None` (not one of them).
    pub(super) fn more_api(&mut self, call: &Call, cx: &mut Context<Self>) -> Option<Reply> {
        let p = &call.params;
        Some(match call.method.as_str() {
            // whether recordings also keep every part, for the Editor (Record's Raw switch); `on` sets it
            "record.raw" => (|| {
                if let Some(raw) = p.get("on").and_then(Value::as_bool) {
                    let rec = &self.studio.read(cx).workspace().outputs.recording;
                    if rec.raw != raw {
                        let settings = lightair_model::RecordingSettings { raw, ..rec.clone() };
                        let label = if raw { "Turn Raw on" } else { "Turn Raw off" };
                        self.remote_exec(call.client, label, vec![Command::SetRecordingSettings { settings }], cx)?;
                    }
                }
                let studio = self.studio.read(cx);
                Ok(json!({"raw": studio.workspace().outputs.recording.raw, "keeping_parts": studio.is_taking()}))
            })(),
            "commands.list" => Ok(json!({"commands": lightair_model::command_list::command_list(text(p, "filter"))})),
            "avatar.library" => Ok(json!({"avatars": self.avatar_library.avatars.iter().map(|e| json!({
                "id": e.id, "name": e.name, "file": e.file, "kind": e.kind(),
            })).collect::<Vec<_>>()})),
            "avatar.status" => self.avatar_source(p, cx).map(|s| self.avatar_json(&s, cx)),
            "avatar.change" => (|| {
                let source = self.avatar_source(p, cx)?;
                let key = text(p, "avatar").ok_or_else(|| {
                    ApiError::invalid("`avatar` is needed (a library entry's id or name, from avatar library)")
                })?;
                let entry = pick(self.avatar_library.avatars.iter(), key, |e| e.id, |e| e.name.as_str())
                    .ok_or_else(|| ApiError::not_found(format!("no avatar {key} in the library")))?
                    .id;
                self.use_avatar(entry, Some(source.id), cx);
                Ok(json!({}))
            })(),
            "avatar.expression" => (|| {
                let source = self.avatar_source(p, cx)?;
                let expression = text(p, "expression").unwrap_or("");
                let status = self.studio.read(cx).engine().call(move |s| s.reconciler.avatar_status(source.id));
                if !expression.is_empty()
                    && let Some(st) = &status
                    && !st.expressions.is_empty()
                    && !st.expressions.iter().any(|e| e == expression)
                {
                    return Err(ApiError::not_found(format!(
                        "{} has no expression {expression} (it has: {})",
                        source.name,
                        st.expressions.join(", ")
                    )));
                }
                let mut settings = source.settings.clone();
                settings["expression"] = json!(expression);
                let label = if expression.is_empty() {
                    "Clear expression".to_owned()
                } else {
                    format!("Expression {expression}")
                };
                self.remote_exec(
                    call.client,
                    &label,
                    vec![Command::SetSourceSettings { source: source.id, settings }],
                    cx,
                )?;
                Ok(json!({}))
            })(),
            "cohost.status" => {
                let w = self.studio.read(cx).workspace().clone();
                let live = live_cohosts(&w);
                let active = active_cohost(&live).map(|s| s.id);
                let st = self.piair.state();
                Ok(json!({
                    "cohosts": live.iter().map(|s| json!({
                        "source": s.id, "name": s.name, "active": Some(s.id) == active,
                        "on": s.settings[COHOST]["on"].as_bool() != Some(false),
                    })).collect::<Vec<_>>(),
                    "running": st.running,
                    "status": st.status,
                    "error": st.error,
                    "paused": st.paused,
                    "installed": crate::piair::proc::available(),
                }))
            }
            "cohost.set" => (|| {
                let on = p.get("on").and_then(Value::as_bool).ok_or_else(|| ApiError::invalid("`on` is needed"))?;
                let w = self.studio.read(cx).workspace().clone();
                let source = match text(p, "source") {
                    Some(key) => (**source_by(&w, key)?).clone(),
                    None => active_cohost(&live_cohosts(&w)).cloned().ok_or_else(|| {
                        ApiError::not_found(
                            "there's no AI co-host in the workspace (add one with Add Object › AI co-host)",
                        )
                    })?,
                };
                if !is_cohost(&source) {
                    return Err(ApiError::invalid(format!("{} isn't an AI co-host", source.name)));
                }
                let mut settings = source.settings.clone();
                settings[COHOST]["on"] = json!(on);
                let label = if on { "Turn the AI co-host on" } else { "Turn the AI co-host off" };
                self.remote_exec(
                    call.client,
                    label,
                    vec![Command::SetSourceSettings { source: source.id, settings }],
                    cx,
                )?;
                Ok(json!({"on": on}))
            })(),
            "cohost.say" => (|| {
                let t = text(p, "text").ok_or_else(|| ApiError::invalid("`text` is needed"))?;
                let w = self.studio.read(cx).workspace().clone();
                let live = live_cohosts(&w);
                let active =
                    active_cohost(&live).ok_or_else(|| ApiError::state("there's no AI co-host in the workspace"))?;
                if active.settings[COHOST]["on"].as_bool() == Some(false) {
                    return Err(ApiError::state("the AI co-host is off (cohost on)"));
                }
                self.piair.say_line(t).map_err(ApiError::state)?;
                Ok(json!({"said": t}))
            })(),
            "screen.zoom_to" => (|| {
                let frame = match text(p, "display") {
                    Some(d) => lightair_platform::input::display_frame(d)
                        .ok_or_else(|| ApiError::not_found(format!("no display {d} (list_capture_targets display)")))?,
                    None => lightair_platform::input::main_display(),
                };
                let (x, y) = match (num(p, "x"), num(p, "y"), num(p, "fx"), num(p, "fy")) {
                    (Some(x), Some(y), ..) => (x.clamp(0.0, frame.2), y.clamp(0.0, frame.3)),
                    (_, _, Some(fx), Some(fy)) => (fx.clamp(0.0, 1.0) * frame.2, fy.clamp(0.0, 1.0) * frame.3),
                    _ => return Err(ApiError::invalid("x and y (display points), or fx and fy (0 to 1), are needed")),
                };
                let hold = num(p, "hold_s").unwrap_or(4.0).clamp(0.5, 15.0);
                lightair_host::zoom_to::zoom_to(
                    (frame.0 + x, frame.1 + y),
                    num(p, "scale"),
                    Duration::from_secs_f32(hold),
                );
                Ok(json!({"at": [frame.0 + x, frame.1 + y], "hold_s": hold}))
            })(),
            "screen.zoom_release" => {
                lightair_host::zoom_to::release();
                Ok(json!({}))
            }
            _ => return None,
        })
    }

    /// The avatar a call is about: `source`, or the only avatar in the workspace.
    fn avatar_source(&self, p: &Value, cx: &Context<Self>) -> Result<Source, ApiError> {
        let w = self.studio.read(cx).workspace().clone();
        let source = match text(p, "source") {
            Some(key) => (**source_by(&w, key)?).clone(),
            None => {
                let avatars: Vec<&std::sync::Arc<Source>> = w.sources.values().filter(|s| s.kind == AVATAR).collect();
                match avatars.as_slice() {
                    [one] => (***one).clone(),
                    [] => return Err(ApiError::not_found("the workspace has no avatar")),
                    _ => {
                        return Err(ApiError::invalid(format!(
                            "there are several avatars, so `source` is needed: {}",
                            avatars.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
                        )));
                    }
                }
            }
        };
        if source.kind != AVATAR {
            return Err(ApiError::invalid(format!("{} isn't an avatar", source.name)));
        }
        Ok(source)
    }

    fn avatar_json(&self, s: &Source, cx: &Context<Self>) -> Value {
        let id: Id = s.id;
        let status = self.studio.read(cx).engine().call(move |st| st.reconciler.avatar_status(id));
        let library = s.settings.get("library").and_then(|l| serde_json::from_value::<Id>(l.clone()).ok());
        json!({
            "source": s.id,
            "name": s.name,
            "file": s.settings.get("file"),
            "library": library.and_then(|l| self.avatar_library.get(l)).map(|e| json!({"id": e.id, "name": e.name})),
            "expression": s.settings.get("expression").and_then(Value::as_str).unwrap_or(""),
            "loaded": status.as_ref().is_some_and(|st| st.loaded),
            "model": status.as_ref().map(|st| st.name.clone()),
            "error": status.as_ref().map(|st| st.error.clone()).filter(|e| !e.is_empty()),
            "expressions": status.as_ref().map(|st| st.expressions.clone()).unwrap_or_default(),
            "costumes": status.as_ref().map(|st| st.costumes.clone()).unwrap_or_default(),
            "cohost": is_cohost(s),
        })
    }
}
