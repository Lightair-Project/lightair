//! What happens to a finished recording: it's put in the Library as a take, and a small notice
//! says so.
//!
//! **The card plugs in here** (docs/plans/quick-record.md, step 6): [`Quick::after`] is the one place
//! every finished recording passes through, with its folder, length and why it ended. The card takes
//! the notice's place. With Raw off the parts are to go once the video is made, which is step 6's
//! too: until then they stay, and [`MARK`] in the folder says they were not asked for.

use std::path::Path;

use gpui_kit::*;
use lightair_host::quick_take::{Ended, Finished};
use lightair_platform::status_item::time_text;
use lightair_store::recordings::{Index, Item};

use super::{Notice, Quick, home};

/// In a quick recording's folder: `{"raw": false}` when only the video was wanted.
pub const MARK: &str = "quick.json";

/// Marks a finished recording and puts it in the Library of the workspace that's open.
pub fn file(f: &Finished, raw: bool, workspace: Option<&Path>) -> Option<Item> {
    let mark = serde_json::json!({ "raw": raw, "ended": ended(&f.why) });
    if let Err(e) = std::fs::write(f.folder.join(MARK), mark.to_string()) {
        tracing::warn!(%e, "quick record: a recording couldn't be marked");
    }
    let item = f.item()?;
    if let Some(dir) = workspace
        && let Err(e) = Index::add_to(dir, item.clone())
    {
        tracing::warn!(%e, "quick record: couldn't write the recordings index");
    }
    tracing::info!(ms = f.duration_ms, raw, ended = ended(&f.why), "quick record: saved");
    Some(item)
}

fn ended(why: &Ended) -> &'static str {
    match why {
        Ended::Asked => "asked",
        Ended::WindowClosed => "window-closed",
        Ended::DisplayGone => "display-gone",
        Ended::DiskFull => "disk-full",
        Ended::Problem(_) => "problem",
    }
}

impl Quick {
    /// A recording is finished.
    pub(super) fn after(&mut self, f: Finished, cx: &mut Context<Self>) {
        let workspace = home::workspace(cx);
        let kept = file(&f, self.kept.raw, workspace.as_deref()).is_some();
        self.kept.last = Some(f.folder.clone());
        self.kept.save();
        self.show_icon(cx);
        cx.defer(home::library_changed);
        let time = time_text(f.duration_ms / 1000);
        let (detail, warn) = match &f.why {
            Ended::Asked => (Some(time), false),
            Ended::WindowClosed => (Some(format!("{time}. The window was closed.")), false),
            Ended::DisplayGone => (Some(format!("{time}. The display was unplugged.")), true),
            Ended::DiskFull => (Some(format!("{time}. The disk is full.")), true),
            Ended::Problem(why) => (Some(format!("{time}. It stopped early: {why}")), true),
        };
        let title = if kept { "Saved to the Library" } else { "Recording saved" };
        self.say(Notice { show: kept, warn, ..Notice::new(title, detail) }, cx);
    }
}
