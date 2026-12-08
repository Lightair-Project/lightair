//! The footer's free space on the recording drive, beside the frame rate: read every ten seconds,
//! every second while recording (so it visibly goes down), and coloured as it runs low while
//! recording. A view of its own, redrawn on the studio's 1 Hz reading only.

use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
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
        let low = |bytes: u64| recording && free < bytes;
        let colour = if low(2_000_000_000) {
            tok::error()
        } else if low(10_000_000_000) {
            tok::warn()
        } else if recording {
            tok::accent_primary()
        } else {
            tok::text_tertiary()
        };
        let used = if total > 0 { 1.0 - free as f32 / total as f32 } else { 0.0 };
        let tip = format!(
            "{} free of {}. Recordings are saved to {}. Click to show them.",
            crate::storage::bytes(free, false),
            crate::storage::bytes(total, false),
            folder.display()
        );
        div()
            .id("recording-storage")
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(24.))
            .px_2()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(11.))
            .hover(|d| d.bg(tok::bg_raised()))
            .child(ui::icon("hard-drive").size(px(12.)).text_color(if recording { colour } else { tok::text_tertiary() }))
            .child(
                div()
                    .when(recording, |d| d.font_family(crate::ui::MONO))
                    .text_color(if recording { colour } else { tok::text_secondary() })
                    .child(format!("{} free", crate::storage::bytes(free, recording))),
            )
            // how full the drive is
            .child(
                div()
                    .w(px(32.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(tok::border())
                    .child(div().h_full().rounded_full().bg(colour).w(relative(used.clamp(0.0, 1.0)))),
            )
            .tooltip(ui::tip(tip))
            .on_click(move |_, _, cx| {
                let _ = std::fs::create_dir_all(&folder);
                cx.open_url(&format!("file://{}", folder.to_string_lossy()))
            })
            .into_any_element()
    }
}
