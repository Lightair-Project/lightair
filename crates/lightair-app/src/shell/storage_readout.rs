//! The footer's free space on the recording drive, beside the frame rate: the drive icon and "free/total GB", read
//! every ten seconds, every second while recording, and coloured only as it runs low while
//! recording. A view of its own, redrawn on the studio's 1 Hz reading only.

use std::time::Instant;

use gpui_kit::*;
use lightair_host::outputs::{OutputKey, runtime};

use crate::studio::Studio;
use crate::ui::{self, tok};

/// How low the drive runs while recording (its colour).
#[derive(Clone, Copy, PartialEq)]
enum Low {
    No,
    Some,
    Very,
}

pub(super) struct StorageReadout {
    studio: Entity<Studio>,
    disk: crate::storage::DiskWatch,
    /// What it shows: (text, how low it runs, folder); redrawn only when this changes.
    shown: Option<(String, Low, String)>,
}

impl StorageReadout {
    pub(super) fn new(studio: Entity<Studio>, cx: &mut Context<Self>) -> Self {
        // the drive looked at on the studio's 1 Hz reading (not while drawing)
        cx.subscribe(&studio, |this, _, _: &crate::studio::StatsRead, cx| {
            let shown = this.look(cx);
            if shown != this.shown {
                this.shown = shown;
                cx.notify();
            }
        })
        .detach();
        let mut this = Self { studio, disk: Default::default(), shown: None };
        this.shown = this.look(cx);
        this
    }

    /// Looks at the drive when it's time, and says what to show.
    fn look(&mut self, cx: &App) -> Option<(String, Low, String)> {
        let studio = self.studio.read(cx);
        let folder = studio.recording_folder();
        let workspace = studio.workspace();
        let recording = studio.studio_take_status().is_some()
            || workspace.canvases.iter().any(|f| runtime().get(OutputKey::Recording(f.id)).state.is_running());
        // while recording, the recording's own disk watch (rec_watch) reads the free space every
        // second; the drive is then looked at here only for its size, at the idle pace
        let disk = studio.disk_status().filter(|_| recording);
        self.disk.poll(&folder, recording && disk.is_none(), Instant::now(), lightair_platform::files::space);
        let (free, total) = self.disk.space?;
        let free = disk.as_ref().map_or(free, |d| d.free_bytes);
        // plain text; only running low while recording colours it: the time left under the
        // warning time (Settings › Recording › Disk) is amber, a recording stopped for the disk red
        let warn = std::time::Duration::from_secs(workspace.outputs.recording.disk_warn_minutes as u64 * 60);
        let left = disk.and_then(|d| d.left);
        let stopped = studio.notice_shown().is_some_and(|n| n.error);
        let colour = if stopped {
            Low::Very
        } else if left.is_some_and(|l| l < warn) || disk.is_some_and(|d| d.write_behind) {
            Low::Some
        } else {
            Low::No
        };
        // "14.6/994.7 GB", each with its unit when they differ ("812.4 MB/1.0 TB")
        let (free_text, total_text) = (crate::storage::bytes(free, false), crate::storage::bytes(total, false));
        let text = match (free_text.rsplit_once(' '), total_text.rsplit_once(' ')) {
            (Some((f, fu)), Some((t, tu))) if fu == tu => format!("{f}/{t} {tu}"),
            _ => format!("{free_text}/{total_text}"),
        };
        let mut tip = format!("Free space for recordings, in {}", folder.display());
        let mut text = text;
        if let Some(d) = disk {
            if let Some(l) = left {
                tip.push_str(&format!("\nTime left at this bit rate: {}", crate::rec_watch::format_left(l)));
                if colour == Low::Some && left.is_some_and(|l| l < warn) {
                    text.push_str(&format!(" · {}", crate::rec_watch::format_left(l)));
                }
            }
            tip.push_str(&format!("\nWriting: {}/s", crate::storage::bytes(d.bytes_per_second, false)));
            tip.push_str(&format!("\nFree: {}", text.split(" · ").next().unwrap_or_default()));
        }
        Some((text, colour, tip))
    }
}

impl Render for StorageReadout {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Some((text, low, tip)) = self.shown.clone() else {
            return div().into_any_element();
        };
        let colour = match low {
            Low::Very => tok::error(),
            Low::Some => tok::warn(),
            Low::No => tok::text_secondary(),
        };
        div()
            .id("recording-storage")
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(11.))
            .text_color(colour)
            .child(ui::icon("hard-drive").size(px(12.)).text_color(tok::text_tertiary()))
            .child(div().font_family(crate::ui::MONO).child(text))
            .tooltip(ui::tip(tip))
            .into_any_element()
    }
}
