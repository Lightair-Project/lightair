//! A take's screen recorded faster than the canvas (docs/plans/screen-studio-leftovers.md, SS3-2):
//! the Video tab says the rate it was recorded at and, when the canvas is slower, offers to match
//! it (one undo step).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::looks::with_hint;
use super::*;
use lightair_render::sequence::Clip;

/// The rate a take's screen was recorded at, from its `take.json` (read once a take).
fn screen_fps(take: &Path) -> Option<f64> {
    static SEEN: Mutex<Option<HashMap<PathBuf, Option<f64>>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let map = seen.get_or_insert_with(HashMap::new);
    *map.entry(take.to_path_buf()).or_insert_with(|| {
        let text = std::fs::read_to_string(take.join("take.json")).ok()?;
        let json: serde_json::Value = serde_json::from_str(&text).ok()?;
        json["video"].as_array()?.iter().find(|v| v["kind"] == "screen")?["fps"].as_f64().filter(|f| *f > 0.0)
    })
}

impl EditSession {
    /// "Recorded at 120 fps", with Match canvas when the canvas is slower.
    pub(super) fn recorded_rate_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let Some(take) = self.medium(c.media).and_then(|m| m.studio_take.clone()) else { return body };
        let Some(recorded) = screen_fps(&take) else { return body };
        let canvas = self.seq().map_or(recorded, |s| s.fps);
        let title = with_hint(
            div().text_size(px(12.)).text_color(tok::text_secondary()).child(format!("Recorded at {} fps", fps_label(recorded))),
            "How often the take's screen was recorded (Live › Screen recording options › Frame rate).",
        );
        let mut part = div().flex().flex_col().gap_1().child(div().flex().items_center().min_h(px(28.)).child(title.flex_1()));
        if recorded > canvas + 0.01 {
            let ratio = recorded / canvas;
            let share = if (ratio - 2.0).abs() < 0.01 {
                "half the frames play and export".to_string()
            } else if (ratio - ratio.round()).abs() < 0.01 {
                format!("1 frame in {} plays and exports", ratio.round())
            } else {
                format!("{} of every {} frames play and export", fps_label(canvas), fps_label(recorded))
            };
            part = part.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_size(px(11.)).text_color(tok::warn()).child(format!("The canvas is {} fps, so {share}.", fps_label(canvas))))
                    .child(Button::new("ed-match-canvas-fps").label("Match canvas").xsmall().outline().on_click(cx.listener(move |this, _, _, cx| this.change(|s| s.fps = recorded, cx)))),
            );
        } else if (recorded - canvas).abs() <= 0.01 && recorded > 60.5 {
            part = part.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::icon("circle-check").size(px(12.)).text_color(tok::ok()))
                    .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child(format!("Canvas is {} fps", fps_label(canvas)))),
            );
        }
        body.child(part)
    }
}
