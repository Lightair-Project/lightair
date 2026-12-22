//! The stills of raw recordings that hide something: a card's picture (the Library's, the Media
//! panel's, a phone's list), made from the take as it opens, with its Privacy cuts and Face blur
//! as they were live. The picture taken of the program while it recorded isn't used for such a
//! take: it can show what the take hides.
//!
//! [`shown`] says which file to show, and asks for it when it isn't made yet. One thread makes
//! them, one at a time and only when asked: first with the faces' whole picture hidden, then with
//! the faces blurred, once those in that one picture are found (not in the whole recording). The
//! Studio puts each in the take's Library entry ([`made`]). Its name says what it's of and what it
//! is (`<id>-<stamp>.hidden.png`, `<id>-<stamp>.seen.png`), so one from before the take changed, or
//! made some other way, is made again.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{LazyLock, Mutex};

use lightair_model::Id;
use lightair_render::{covers, face_blur};
use lightair_store::recordings::{self, Item, Kind};

/// A still made: the workspace, the take's Library entry, its file.
pub type Made = (PathBuf, Id, PathBuf);

#[derive(Default)]
struct Work {
    /// Asked for and not made yet; those that couldn't be aren't tried again this session.
    asked: Vec<(PathBuf, Id)>,
    made: Vec<Made>,
    to: Option<Sender<(PathBuf, Item)>>,
}

static WORK: LazyLock<Mutex<Work>> = LazyLock::new(Default::default);

/// The folder of a raw recording that hides something of what it recorded.
fn hiding(item: &Item) -> Option<PathBuf> {
    if item.kind != Kind::StudioTake {
        return None;
    }
    let raw = |f: &recordings::File| f.path.parent().filter(|p| recordings::is_raw_folder(p)).map(Path::to_path_buf);
    let folder = item.files.iter().find_map(raw)?;
    (face_blur::in_take(&folder) || !covers::windows(&folder).is_empty()).then_some(folder)
}

/// What the take in `folder` hides and how stills are made now, for their names.
fn stamp(folder: &Path) -> String {
    use std::hash::{Hash, Hasher};
    /// Changed when stills are made another way.
    const MADE: u32 = 1;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    MADE.hash(&mut h);
    for f in ["take.json", lightair_store::privacy_cuts::FILE, lightair_store::privacy_cuts::SLATE_FILE] {
        std::fs::read(folder.join(f)).ok().hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// Whether `still` was made of the take in `folder` as it is now, and with its faces found.
fn state(still: &Path, folder: &Path) -> Option<bool> {
    let name = still.file_name()?.to_string_lossy().into_owned();
    let of = name.strip_suffix(".seen.png").map(|n| (n, true)).or(name.strip_suffix(".hidden.png").map(|n| (n, false)));
    of.filter(|(n, _)| n.ends_with(&stamp(folder))).map(|(_, seen)| seen)
}

/// The picture to show for `item` of `workspace`, when it's there. A raw recording that hides
/// something never has the one taken as it recorded: none until its own is made. (It looks at the
/// disk: once per change of the list, not on every draw.)
pub fn shown(workspace: &Path, item: &Item) -> Option<PathBuf> {
    let there = item.thumbnail.clone().filter(|t| t.is_file());
    // (one still recording has no take.json: what it shows is what was sent)
    let Some(folder) = hiding(item) else { return there };
    let state = there.as_ref().and_then(|t| state(t, &folder));
    if state != Some(true) {
        ask(workspace, item);
    }
    there.filter(|_| state.is_some())
}

fn ask(workspace: &Path, item: &Item) {
    let mut work = WORK.lock().unwrap();
    let key = (workspace.to_path_buf(), item.id);
    if work.asked.contains(&key) {
        return;
    }
    let to = work.to.get_or_insert_with(|| {
        let (to, from) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("take-stills".into()).spawn(move || run(from));
        to
    });
    if to.send((key.0.clone(), item.clone())).is_ok() {
        work.asked.push(key);
    }
}

/// The stills made since last asked.
pub fn made() -> Vec<Made> {
    std::mem::take(&mut WORK.lock().unwrap().made)
}

fn run(asked: Receiver<(PathBuf, Item)>) {
    for (workspace, item) in asked {
        let done = make(&workspace, &item, |file| {
            WORK.lock().unwrap().made.push((workspace.clone(), item.id, file));
        });
        match done {
            // (asked for again if the take changes)
            Some(true) => WORK.lock().unwrap().asked.retain(|k| *k != (workspace.clone(), item.id)),
            // hidden whole, or not made: the same next time
            _ => tracing::warn!(take = %item.title, "a take's still has its whole picture hidden, or couldn't be made"),
        }
    }
}

/// Makes `item`'s stills, telling `made` of each. Whether the last has its faces found.
fn make(workspace: &Path, item: &Item, mut made: impl FnMut(PathBuf)) -> Option<bool> {
    let folder = hiding(item)?;
    let looks = workspace.join("recordings").join("edits");
    let still = crate::editor::take_player::Still::open(item, &looks)?;
    // about where a take's still is taken, but where nothing is cut (else what was sent instead)
    let end = still.duration_ms().max(1) - 1;
    let cuts = covers::windows(&folder);
    let clear = |t: &u64| *t <= end && !cuts.iter().any(|w| (w.from..w.to).contains(t));
    let first = 3_000.min(end / 2);
    let at = std::iter::once(first).chain(cuts.iter().map(|w| w.to)).chain([0]).find(clear).unwrap_or(first);
    let dir = recordings::thumbnails_dir(workspace);
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = stamp(&folder);
    let mut write = |seen: bool| -> Option<()> {
        let to = dir.join(format!("{}-{stamp}.{}.png", item.id, if seen { "seen" } else { "hidden" }));
        still.picture(at)?.save_with_format(&to, image::ImageFormat::Png).ok()?;
        made(to);
        Some(())
    };
    if still.blurred() {
        write(false)?;
        if !still.find_faces(at) {
            return Some(false);
        }
    }
    write(true)?;
    Some(true)
}

/// The still of `item` made now, on this thread (for a list a phone waits for).
pub fn make_now(workspace: &Path, item: &Item) -> Option<PathBuf> {
    let mut last = None;
    make(workspace, item, |file| {
        WORK.lock().unwrap().made.push((workspace.to_path_buf(), item.id, file.clone()));
        last = Some(file);
    });
    last
}

/// Whether `item`'s still has to be made here.
pub fn hides(item: &Item) -> bool {
    hiding(item).is_some()
}

#[cfg(test)]
pub(crate) mod tests;
