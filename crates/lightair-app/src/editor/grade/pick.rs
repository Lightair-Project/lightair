//! The one eyedropper the Editor's colour controls share (Chroma key's Pick, Colour range's
//! Pick, Curves' Pick from picture): the app's screen eyedropper (`crate::eyedropper`), so a
//! click anywhere on the stage reads the colour shown there.

use super::super::*;

/// A picked colour (0xRRGGBB, sRGB) as hue (a turn), saturation and brightness (0..1).
pub(super) fn hsl_of(rgb: u32) -> (f32, f32, f32) {
    let c = [(rgb >> 16 & 255) as f32 / 255.0, (rgb >> 8 & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0];
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let d = mx - mn;
    let h = if d < 1e-5 {
        0.0
    } else if mx == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if mx == c[1] {
        2.0 + (c[2] - c[0]) / d
    } else {
        4.0 + (c[0] - c[1]) / d
    } / 6.0;
    (h, if mx > 1e-5 { d / mx } else { 0.0 }, 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2])
}

/// A picked colour as r, g, b in 0..1.
pub(super) fn unit_of(rgb: u32) -> [f32; 3] {
    [(rgb >> 16 & 255) as f32 / 255.0, (rgb >> 8 & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0]
}

impl EditSession {
    /// Shows the eyedropper; `done` gets the colour picked, or `None` if it was cancelled.
    pub(in crate::editor) fn pick_from_stage(
        &mut self,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<u32>, &mut Context<Self>) + 'static,
    ) {
        if !crate::eyedropper::AVAILABLE {
            done(self, None, cx);
            return;
        }
        let picked = crate::eyedropper::pick();
        cx.spawn(async move |this, cx| {
            let result = loop {
                match picked.try_recv() {
                    Ok(r) => break r,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor().timer(std::time::Duration::from_millis(30)).await
                    }
                    Err(_) => break None,
                }
            };
            let _ = this.update(cx, |this, cx| done(this, result, cx));
        })
        .detach();
    }
}

/// The eyedropper's button.
pub(super) fn button(id: impl Into<ElementId>, tip: &'static str) -> Stateful<Div> {
    ui::icon_button(id, "pipette", tok::text_secondary()).tooltip(ui::tip(tip))
}
