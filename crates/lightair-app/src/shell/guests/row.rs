//! A guest in the Hierarchy is a row like any other: its state is only the colour of its person
//! icon (green on air, amber asking to join or struggling, red can't connect or not recording on
//! their side, grey left or not connected). What's wrong with a guest goes to the footer's Guest
//! status, with the fix (`problems`); the details are in their Inspector.

use gpui_kit::*;
use lightair_model::{Source, Workspace};

use super::{Look, State};
use crate::ui::tok;

/// The colour of a guest's icon in the Hierarchy.
pub(in crate::shell) fn icon_colour(source: &Source) -> Hsla {
    let look = Look::of(source);
    if look.not_recording().is_some() {
        return tok::error();
    }
    match look.state {
        State::Live => tok::ok(),
        State::Asking | State::Struggling | State::Reconnecting => tok::warn(),
        State::CantConnect => tok::error(),
        _ => tok::text_tertiary(),
    }
}

/// What to do about a guest's problem.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fix {
    /// Add a relay (Connect Cloudflare).
    AddRelay,
    /// Select them: their Inspector has the details.
    Show(lightair_model::Id),
}

/// Something wrong with a guest: what, the details, how bad, the fix.
#[derive(Debug, Clone)]
pub(super) struct Problem {
    pub title: String,
    pub detail: String,
    pub error: bool,
    pub fix: Fix,
}

/// What's wrong with guests now, worst first, for the footer's Guest status.
pub(super) fn problems(workspace: &Workspace) -> Vec<Problem> {
    let mut out = Vec::new();
    for s in workspace.sources.values().filter(|s| s.kind == super::KIND) {
        let look = Look::of(s);
        let first = s.name.split_whitespace().next().unwrap_or(&s.name).to_string();
        let show = Fix::Show(s.id);
        if look.state == State::CantConnect {
            out.push(Problem {
                title: format!("{first} can't connect"),
                error: true,
                detail: format!(
                    "Their network blocks direct calls. Add a relay, or ask {first} to try another network."
                ),
                fix: Fix::AddRelay,
            });
        }
        if let Some(why) = look.not_recording() {
            out.push(Problem {
                title: format!("{first} isn't recording on their side"),
                error: true,
                detail: if why.is_empty() {
                    "Their browser can't record, or has no room: only the call's sound and picture reach the recording."
                        .into()
                } else {
                    format!("{why}. Only the call's sound and picture reach the recording.")
                },
                fix: show.clone(),
            });
        }
        if look.state == State::Struggling {
            let st = look.facts.stats.unwrap_or_default();
            out.push(Problem {
                title: format!("{first}'s connection is struggling"),
                error: false,
                detail: format!(
                    "{:.1} % lost, {} ms round trip: their picture and sound may break up.",
                    st.loss * 100.0,
                    st.rtt_ms
                ),
                fix: show.clone(),
            });
        }
        if look.state == State::Reconnecting {
            out.push(Problem {
                title: format!("{first} is reconnecting"),
                error: false,
                detail: "Their connection dropped; their page is trying again.".into(),
                fix: show.clone(),
            });
        }
        if look.facts.report.as_ref().is_some_and(|r| r.too_loud)
            && matches!(look.state, State::Live | State::Struggling)
        {
            out.push(Problem {
                title: format!("{first} is too loud"),
                error: false,
                detail: format!("Their sound clips before it reaches this Mac: ask {first} to turn the mic down."),
                fix: show,
            });
        }
    }
    out.sort_by_key(|p| !p.error);
    out
}
