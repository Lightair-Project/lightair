//! A project made by a newer Lightair (docs/plans/editor-parity.md, S3): its format is past
//! this version's, so saving over it could lose what this version doesn't understand. It opens
//! read-only: it plays and exports, a banner says why it can't be changed, and "Save as copy"
//! makes an editable copy in this version's format (what it doesn't know kept as it was).

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;

use super::EditSession;
use crate::ui::{self, tok};

impl EditSession {
    /// Whether the open project is read-only (a newer Lightair made it).
    pub(super) fn read_only(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.is_newer())
    }

    /// A change was tried on a read-only project: said why, nothing changed.
    pub(super) fn refuse_read_only(&mut self, cx: &mut Context<Self>) {
        self.note = Some(
            "This project was made by a newer Lightair, so it's read-only. Save it as a copy to change it.".into(),
        );
        cx.notify();
    }

    /// Save as Copy: the open project saved as a new one in this version's format, and that
    /// copy is what's open from now on (editable).
    pub(super) fn save_as_copy(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.as_mut()) else {
            return Err("no project is open".into());
        };
        p.save_as_copy(&ws).map_err(|e| e.to_string())?;
        let name = p.name.clone();
        self.note = Some(format!("Saved as “{name}”: this copy can be changed.").into());
        self.revision += 1;
        cx.notify();
        Ok(name)
    }

    /// Over the canvas while the open project is read-only: why, and the way out.
    pub(super) fn newer_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.read_only() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .mx_3()
                .mt_2()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(tok::warn())
                .bg(tok::bg_raised())
                .child(ui::icon("lock").size(px(16.)).text_color(tok::warn()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Made by a newer Lightair"),
                        )
                        .child(div().text_size(px(11.5)).text_color(tok::text_secondary()).child(
                            "It plays and exports here; changing it could lose what this version doesn't know.",
                        )),
                )
                .child(
                    Button::new("ed-save-copy")
                        .label("Save as copy")
                        .icon(ui::icon("copy"))
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(e) = this.save_as_copy(cx) {
                                this.note = Some(format!("The copy couldn't be saved: {e}").into());
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
        )
    }
}
