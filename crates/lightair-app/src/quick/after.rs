//! What happens to a finished recording: it's put in the Library as a take, its video is made
//! (`make`), and the card shows it (`card`). [`Quick::after`] is the one place every one passes through.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use lightair_host::quick_take::{Ended, Finished};
use lightair_model::Id;
use lightair_store::recordings::{Index, Item};
use serde::{Deserialize, Serialize};

use super::style::Style;
use super::{Notice, Quick, home, make};

/// In a quick recording's folder: what's known of it beyond a take's own files.
const MARK: &str = "quick.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    /// Every part is to be kept, not only the video.
    pub raw: bool,
    /// Why it ended.
    pub ended: String,
    /// The look it's made with.
    pub style: Option<Style>,
    /// Where it's in the Library.
    pub workspace: Option<PathBuf>,
    pub item: Option<Id>,
    /// Its video, once it's made and has been opened.
    pub video: Option<PathBuf>,
    /// The project Edit made of it.
    pub project: Option<Id>,
    /// Edit was pressed: its parts stay whatever `raw` says.
    pub keep: bool,
    /// How many starts of Lightair have tried to make its video.
    pub tries: u32,
}

impl Mark {
    pub fn read(folder: &Path) -> Option<Mark> {
        serde_json::from_slice(&std::fs::read(folder.join(MARK)).ok()?).ok()
    }

    fn write(&self, folder: &Path) -> std::io::Result<()> {
        let part = folder.join("quick.part");
        std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(part, folder.join(MARK))
    }

    /// Changes the one in `folder`; as it is then.
    pub fn change(folder: &Path, f: impl FnOnce(&mut Mark)) -> Option<Mark> {
        // (the card and the video's thread both do)
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Mark::read(folder)?;
        f(&mut m);
        if let Err(e) = m.write(folder) {
            tracing::warn!(%e, "quick record: a recording's mark couldn't be written");
        }
        Some(m)
    }
}

/// Marks a finished recording and puts it in the Library of the workspace that's open.
pub fn file(f: &Finished, raw: bool, workspace: Option<&Path>) -> Option<Item> {
    let item = f.item();
    let mark = Mark {
        raw,
        ended: ended(&f.why).into(),
        style: Some(Style::kept()),
        workspace: workspace.map(Path::to_path_buf),
        item: item.as_ref().map(|i| i.id),
        ..Mark::default()
    };
    if let Err(e) = mark.write(&f.folder) {
        tracing::warn!(%e, "quick record: a recording couldn't be marked");
    }
    let item = item?;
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
        file(&f, self.kept.raw, workspace.as_deref());
        self.kept.last = Some(f.folder.clone());
        self.kept.last_video = None;
        let full = f.why == Ended::DiskFull;
        if !full {
            self.kept.pending.push(f.folder.clone());
        }
        self.kept.save();
        self.show_icon(cx);
        cx.defer(home::library_changed);
        let Some(job) = make::Job::of(&f.folder, None) else {
            return self.say(Notice::warning("The recording couldn't be read", None), cx);
        };
        let early = match f.why {
            Ended::DisplayGone => Some("The display was unplugged"),
            Ended::Problem(why) => {
                tracing::warn!(why, "quick record: it stopped early");
                Some("It stopped early")
            }
            Ended::DiskFull => Some("The disk is full"),
            Ended::Asked | Ended::WindowClosed => None,
        };
        if !full {
            job.make();
        }
        self.show_card(job, early.map(Into::into), full, cx);
    }
}
