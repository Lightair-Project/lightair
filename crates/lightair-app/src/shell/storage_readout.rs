//! The footer's free space on the recording drive, beside the frame rate: the drive icon and "free/total GB", read
//! every ten seconds, every second while recording, and coloured only as it runs low while
//! recording. A view of its own, redrawn on the studio's 1 Hz reading only.

use std::time::Instant;

use gpui_kit::*;
use lightair_host::outputs::{OutputKey, runtime};

use crate::studio::Studio;
use crate::ui::{self, tok};

pub(super) struct StorageReadout {
    studio: Entity<Studio>,
    disk: crate::storage::DiskWatch,
}

impl StorageReadout {
    pub(super) fn new(studio: Entity<Studio>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&studio, |_, _, _: &crate::studio::StatsRead, cx| cx.notify()).detach();
        Self { studio, disk: Default::default() }
    }
}

impl Render for StorageReadout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let folder = studio.recording_folder();
        let workspace = studio.workspace();
        let recording = studio.studio_take_status().is_some()
            || workspace.canvases.iter().any(|f| runtime().get(OutputKey::Recording(f.id)).state.is_running());
        self.disk.poll(&folder, recording, Instant::now(), lightair_platform::files::space);
        let Some((free, total)) = self.disk.space else {
            return div().into_any_element();
        };
        // plain text; only running low while recording colours it
        let low = |bytes: u64| recording && free < bytes;
        let colour = if low(2_000_000_000) {
            tok::error()
        } else if low(10_000_000_000) {
            tok::warn()
        } else {
            tok::text_secondary()
        };
        // "14.6/994.7 GB", each with its unit when they differ ("812.4 MB/1.0 TB")
        let (free_text, total_text) = (crate::storage::bytes(free, false), crate::storage::bytes(total, false));
        let text = match (free_text.rsplit_once(' '), total_text.rsplit_once(' ')) {
            (Some((f, fu)), Some((t, tu))) if fu == tu => format!("{f}/{t} {tu}"),
            _ => format!("{free_text}/{total_text}"),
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
            .tooltip(ui::tip(format!("Free space for recordings, in {}", folder.display())))
            .into_any_element()
    }
}
