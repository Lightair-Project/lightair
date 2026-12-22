//! How Quick Record's pieces look. They float over whatever is on screen, not over Lightair's
//! window, so they're dark in either theme (as overlays on footage are); the values are the dark
//! theme's (docs/06-design-system.md).

use gpui_kit::*;

/// The bar, the bubble's buttons.
pub fn bar() -> Hsla {
    rgb(0x1B1B1E).into()
}
/// Lists, cards and notices over it.
pub fn raised() -> Hsla {
    rgb(0x26262B).into()
}
/// What's chosen, and buttons.
pub fn chosen() -> Hsla {
    rgb(0x33333A).into()
}
/// Under the pointer.
pub fn hot() -> Hsla {
    rgb(0x3B3B43).into()
}
pub fn line() -> Hsla {
    rgb(0x3A3A40).into()
}
pub fn text() -> Hsla {
    rgb(0xF0F0F2).into()
}
pub fn text_quiet() -> Hsla {
    rgb(0xA9A9B1).into()
}
/// What can't be chosen.
pub fn text_off() -> Hsla {
    rgb(0x76767F).into()
}
pub fn ink() -> Hsla {
    rgb(0x0E0E0F).into()
}
/// The red under small white text (the on-air red is too light for it).
pub fn red() -> Hsla {
    rgb(0xD3202E).into()
}
pub fn green() -> Hsla {
    rgb(0x34D399).into()
}
pub fn amber() -> Hsla {
    rgb(0xFBBF24).into()
}
/// What isn't chosen is under this: with something chosen, and behind a question.
pub fn dim(strong: bool) -> Hsla {
    rgba(if strong { 0x06080C85 } else { 0x06080C59 }).into()
}

pub fn white() -> Hsla {
    rgb(0xFFFFFF).into()
}

/// Under the bar, lists and cards.
pub fn shadow() -> Vec<BoxShadow> {
    vec![shade(0.45, 10., 26.)]
}

/// Under small things.
pub fn small_shadow() -> Vec<BoxShadow> {
    vec![shade(0.4, 3., 9.)]
}

fn shade(alpha: f32, down: f32, blur: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 0., alpha),
        offset: point(px(0.), px(down)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The text every piece starts from: the app's face, light on dark.
pub fn piece(cx: &App) -> Div {
    div()
        .relative()
        .size_full()
        .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(text())
}

pub fn icon(name: &str, size: f32, colour: Hsla) -> impl IntoElement + use<> {
    crate::ui::icon(name).size(px(size)).text_color(colour).flex_none()
}

/// How loud a microphone is: five bars, `on` of them lit.
pub fn level(on: u8) -> Div {
    div().flex().flex_none().items_end().gap(px(2.)).h(px(12.)).children(
        [0.35f32, 0.55, 0.75, 0.9, 1.0].into_iter().enumerate().map(|(i, h)| {
            let lit = (i as u8) < on;
            div().w(px(3.)).h(px(h * 12.)).rounded(px(1.5)).bg(if lit { green() } else { rgb(0x4A4A52).into() })
        }),
    )
}

/// How wide [`level`] is.
pub const LEVEL_W: f32 = 23.;

/// A button in a card or a list: white for the one that goes on.
pub fn button(id: &'static str, label: &'static str, main: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(32.))
        .px(px(14.))
        .rounded(px(8.))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .bg(if main { white() } else { chosen() })
        .text_color(if main { ink() } else { text() })
        .hover(move |s| s.bg(if main { rgb(0xE6E6E6).into() } else { hot() }))
        .child(label)
}
