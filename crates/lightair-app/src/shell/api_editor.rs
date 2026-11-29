//! The Editor's Remote API methods (`editor.*`, docs/remote-api.md and docs/mcp.md): routed to
//! the Editor's session (editor/api.rs answers them), its refusals turned into the API's errors.
//! An agent deleting a project or a canvas asks the person first (agent_guard.rs).

use lightair_remote::{ApiError, Call, ErrorKind, Reply};

use super::StudioWindow;
use crate::editor::api::Refusal;
use crate::gpui::Context;

impl StudioWindow {
    /// Answers an `editor.*` call; `None` for any other.
    pub(super) fn editor_api(&mut self, call: &Call, cx: &mut Context<Self>) -> Option<Reply> {
        if !call.method.starts_with("editor.") {
            return None;
        }
        let answer = self.editor.update(cx, |e, cx| e.api(&call.method, &call.params, cx))?;
        Some(answer.map_err(|r| match r {
            Refusal::Invalid(m) => ApiError::new(ErrorKind::Invalid, m),
            Refusal::NotFound(m) => ApiError::not_found(m),
            Refusal::State(m) => ApiError::new(ErrorKind::State, m),
        }))
    }
}
