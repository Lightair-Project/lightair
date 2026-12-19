//! AI agents' on-air actions (docs/mcp.md §5, "Confirmation"): an agent connected over MCP
//! (Claude Code, Codex, …) going live, ending the stream, starting or stopping a destination,
//! switching the program while live, stopping everything or removing a scene asks the person
//! first, unless Settings › Remote API lets agents do it without asking.
//!
//! An agent whose client can ask (MCP elicitation) is answered with the question and asks itself;
//! otherwise Lightair asks in its own window (with a system notification saying so; it doesn't
//! come to the front), and the agent's call waits for the answer. PiAir
//! isn't an MCP client: AI streamer mode holds it to its own rules (piair/streamer.rs).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::gpui::{Context, PromptLevel, SystemNotification, Window};
use lightair_host::outputs::runtime;
use lightair_remote::{ApiError, Call, Confirm, ErrorKind};
use serde_json::Value;

use super::StudioWindow;

/// The system notification that says a question is waiting.
const NOTICE: &str = "lightair-agent-ask";

/// How long Lightair's own prompt waits for the person.
const ANSWER_WITHIN: Duration = Duration::from_secs(90);

#[derive(Clone)]
pub(crate) struct AgentGuard {
    /// Agents may go live and end the stream without asking (Settings › Remote API).
    grant: Arc<AtomicBool>,
    asks: futures_channel::mpsc::UnboundedSender<(String, std::sync::mpsc::Sender<bool>)>,
}

impl AgentGuard {
    /// The guard, and the window's task that asks the person.
    pub(super) fn new(grant: bool, window: &mut Window, cx: &mut Context<StudioWindow>) -> Self {
        let (asks, mut queue) = futures_channel::mpsc::unbounded::<(String, std::sync::mpsc::Sender<bool>)>();
        cx.spawn_in(window, async move |_, cx| {
            use futures_util::StreamExt;
            while let Some((question, reply)) = queue.next().await {
                let detail = "An AI agent connected to Lightair (Settings › Remote API) asked for this. \
Settings › Remote API can let agents do it without asking.";
                // Lightair doesn't come to the front or take the keyboard (a Return typed elsewhere
                // mustn't answer), and Return here is Don't Allow: the person chooses Allow
                let answer = cx.update(|window, cx| {
                    cx.show_system_notification(SystemNotification {
                        tag: NOTICE.into(),
                        title: "An AI agent is waiting for you in Lightair".into(),
                        body: question.clone().into(),
                        actions: vec![],
                    });
                    window.prompt(PromptLevel::Warning, &question, Some(detail), &["Don't Allow", "Allow"], cx)
                });
                let allowed = match answer {
                    Ok(rx) => rx.await.ok() == Some(1),
                    Err(_) => false,
                };
                let _ = cx.update(|_, cx| cx.dismiss_system_notification(NOTICE));
                // (a question the agent stopped waiting for does nothing when answered late)
                let _ = reply.send(allowed);
            }
        })
        .detach();
        AgentGuard { grant: Arc::new(AtomicBool::new(grant)), asks }
    }

    pub(super) fn set_grant(&self, on: bool) {
        self.grant.store(on, Ordering::Relaxed);
    }

    /// On the server's thread, before a call is answered: `Err` when it may not go ahead (the
    /// question for an agent that asks itself, or the person's no).
    pub(super) fn check(&self, call: &Call) -> Result<(), ApiError> {
        if call.client != "MCP" || call.confirm == Confirm::Given || self.grant.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(question) = question(&call.method, &call.params) else { return Ok(()) };
        if call.confirm == Confirm::Can {
            return Err(ApiError::confirm(question));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        if self.asks.unbounded_send((question, tx)).is_err() {
            return Err(ApiError::failed("Lightair is closing"));
        }
        match rx.recv_timeout(ANSWER_WITHIN) {
            Ok(true) => Ok(()),
            Ok(false) => {
                Err(ApiError::new(ErrorKind::State, "The person didn't allow it in Lightair, so it wasn't done."))
            }
            Err(_) => Err(ApiError::new(
                ErrorKind::State,
                "Lightair asked the person to allow it and nobody answered, so it wasn't done.",
            )),
        }
    }
}

/// What to ask the person before an agent does this (`None`: it needs no asking now).
pub(super) fn question(method: &str, p: &Value) -> Option<String> {
    let live = runtime().any_stream_running();
    let named =
        |key: &str| p.get(key).and_then(Value::as_str).map(|s| format!("“{s}”")).unwrap_or_else(|| "a scene".into());
    let output = || {
        p.get("output")
            .and_then(Value::as_str)
            .map(|s| format!("the destination “{s}”"))
            .unwrap_or_else(|| "a destination".into())
    };
    Some(match method {
        "stream.start" => "An AI agent wants to go live on every enabled destination.".into(),
        "stream.stop" => "An AI agent wants to end the stream.".into(),
        "stream.toggle" if live => "An AI agent wants to end the stream.".into(),
        "stream.toggle" => "An AI agent wants to go live on every enabled destination.".into(),
        "output.start" | "output.retry" => format!("An AI agent wants to start streaming to {}.", output()),
        "output.stop" | "output.cancel" => format!("An AI agent wants to stop streaming to {}.", output()),
        "output.toggle" => format!("An AI agent wants to start or stop streaming to {}.", output()),
        "scene.switch" if live => format!("An AI agent wants to put {} on air while you're live.", named("scene")),
        "staging.take" if live => "An AI agent wants to take the staged scene to air while you're live.".into(),
        "staging.swap" | "staging.quick" if live => "An AI agent wants to put the staged scene on air while you're live.".into(),
        "staging.tbar" if live && p.get("release").and_then(Value::as_bool).unwrap_or(true) => {
            "An AI agent wants to mix the staged scene into what's on air while you're live.".into()
        }
        "privacy.set" if live && p.get("on").and_then(Value::as_bool) == Some(false) => {
            "An AI agent wants to end the privacy cut: viewers would see the program again.".into()
        }
        "scene.remove" => format!("An AI agent wants to remove the scene {}.", named("scene")),
        // the Editor: a project deleted can't be undone; a canvas takes its timeline with it
        "editor.projects.delete" => format!("An AI agent wants to delete the Editor project {}.", named("project")),
        "editor.canvases.delete" => {
            format!("An AI agent wants to delete the canvas {} and its timeline.", named("canvas"))
        }
        "panic.stop_all" if live || runtime().recording().state.is_running() => {
            "An AI agent wants to stop everything: the stream, the recording and the virtual camera.".into()
        }
        _ => return None,
    })
}
