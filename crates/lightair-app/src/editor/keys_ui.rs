//! A take's keys in the inspector (Screen tab): the keys pressed, drawn over the screen
//! (docs/plans/keycaps.md). Saved with the take's look (`change_look`), so previews and exports
//! draw them the same; Live's screen look seeds it.

use lightair_model::{KeyPosition as P, KeyStyle as S, KeyWhich as W};

use super::looks::{label_hint, with_hint};
use super::*;

impl EditSession {
    /// The Keys section of a take's Screen tab.
    pub(super) fn take_keys_section(&self, m: &Media, body: Div, cx: &mut Context<Self>) -> Div {
        let k = self.look_of(m).keys;
        let mid = m.id;
        let mut body = body
            .child(label_hint(
                "KEYS",
                "Draws the keys you press over the screen, so viewers can follow your shortcuts. Keys typed into password fields are never recorded.",
            ))
            .child(self.chips(
                "ed-keys-on",
                &[("Off", false), ("On", true)],
                k.on,
                move |this, v, cx| this.change_look(mid, |e| e.keys.on = v, cx),
                cx,
            ));
        if !k.on {
            return body;
        }
        let size = {
            let row = self.number(
                SharedString::from("ed-keys-size"),
                "Size",
                k.size * 100.0,
                format!("{:.0}%", k.size * 100.0),
                1.0,
                5.0,
                Some(100.0),
                std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                    this.change_look(mid, |e| e.keys.size = (v / 100.0).clamp(0.5, 2.0), cx)
                }),
                cx,
            );
            with_hint(row, "How big the keys are, 50 to 200 % of their usual size.")
        };
        let stay = {
            let row = self.number(
                SharedString::from("ed-keys-stay"),
                "Stay",
                k.stay_ms as f32 / 1000.0,
                format!("{:.1} s", k.stay_ms as f32 / 1000.0),
                0.05,
                0.1,
                Some(1.2),
                std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                    this.change_look(mid, |e| e.keys.stay_ms = (v.clamp(0.3, 3.0) * 1000.0).round() as u32, cx)
                }),
                cx,
            );
            with_hint(row, "How long a key stays after you let go, 0.3 to 3 seconds.")
        };
        body = body
            .child(with_hint(
                div().text_size(px(12.)).text_color(tok::text_secondary()).child("Which"),
                "Shortcuts: keys held with ⌘, ⌃ or ⌥, and Return, Esc, Tab, the arrows and function keys. All keys also shows typed letters, grouped into words. Keys typed into password fields are never shown or recorded, whichever you choose.",
            ))
            .child(self.chips(
                "ed-keys-which",
                &[("Shortcuts", W::Shortcuts), ("All keys", W::All)],
                k.which,
                move |this, v, cx| this.change_look(mid, |e| e.keys.which = v, cx),
                cx,
            ))
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Style"))
            .child(self.chips(
                "ed-keys-style",
                &[("Dark", S::Dark), ("Light", S::Light), ("Outline", S::Outline), ("Plain", S::Plain)],
                k.style,
                move |this, v, cx| this.change_look(mid, |e| e.keys.style = v, cx),
                cx,
            ))
            .child(with_hint(
                div().text_size(px(12.)).text_color(tok::text_secondary()).child("Position"),
                "Where the keys sit over the picture. They stay put while the picture zooms.",
            ))
            .child(self.chips(
                "ed-keys-top",
                &[("Top left", P::TopLeft), ("Top", P::TopCentre), ("Top right", P::TopRight)],
                k.position,
                move |this, v, cx| this.change_look(mid, |e| e.keys.position = v, cx),
                cx,
            ))
            .child(self.chips(
                "ed-keys-bottom",
                &[("Bottom left", P::BottomLeft), ("Bottom", P::BottomCentre), ("Bottom right", P::BottomRight)],
                k.position,
                move |this, v, cx| this.change_look(mid, |e| e.keys.position = v, cx),
                cx,
            ))
            .child(size)
            .child(stay);
        body
    }
}
