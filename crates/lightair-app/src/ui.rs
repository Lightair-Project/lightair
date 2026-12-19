//! Design tokens and small building blocks (docs/06-design-system.md). Feature code uses these
//! instead of raw colours or sizes. They move into the `lightair-ui` crate as it grows.

use gpui_kit::component::{Icon, Theme, ThemeMode};
use gpui_kit::*;

pub mod motion;
pub mod scrollbar;
pub use scrollbar::ScrollY;

/// The theme's tokens: the dark theme's values, or the light theme's while it's in use
/// ([`set_appearance`]). Some are not used by any panel yet.
#[allow(dead_code)]
pub mod tok {
    use gpui_kit::{Hsla, rgb, rgba};

    // Surfaces, in the dark theme darkest to lightest (the light theme mirrors it): the window
    // behind the panels, the canvas well, a panel's body, its header band, raised controls,
    // selection.
    pub fn bg_app() -> Hsla {
        pick(0x0B0B0C, 0xE3E3E7)
    }
    /// A whole page of content beside a sidebar (the Library): the window's tone on dark, white
    /// on light.
    pub fn bg_page() -> Hsla {
        pick(0x0B0B0C, 0xFFFFFF)
    }
    pub fn bg_canvas_well() -> Hsla {
        pick(0x101012, 0xD8D8DD)
    }
    pub fn bg_panel() -> Hsla {
        pick(0x18181B, 0xF7F7F8)
    }
    /// Panel headers and tab bars: a band above the panel's body.
    pub fn bg_header() -> Hsla {
        pick(0x222226, 0xEDEDF0)
    }
    pub fn bg_raised() -> Hsla {
        pick(0x26262B, 0xE9E9ED)
    }
    pub fn bg_selected() -> Hsla {
        pick(0x33333A, 0xDCDCE2)
    }
    pub fn border() -> Hsla {
        pick(0x2B2B30, 0xDADADF)
    }
    /// Between a header band and its panel's body.
    pub fn border_header() -> Hsla {
        pick(0x34343B, 0xD2D2D8)
    }
    pub fn border_strong() -> Hsla {
        pick(0x41414A, 0xC2C2CA)
    }
    pub fn text() -> Hsla {
        pick(0xF0F0F2, 0x17171A)
    }
    pub fn text_secondary() -> Hsla {
        pick(0xA9A9B1, 0x54545D)
    }
    pub fn text_tertiary() -> Hsla {
        pick(0x76767F, 0x83838D)
    }
    pub fn text_inverse() -> Hsla {
        pick(0x0E0E0F, 0xFFFFFF)
    }
    pub fn accent_primary() -> Hsla {
        pick(0xFFFFFF, 0x141414)
    }
    pub fn interactive() -> Hsla {
        pick(0xEDEDED, 0x141414)
    }
    pub fn live() -> Hsla {
        rgb(0xFF3B4A).into()
    }
    pub fn ok() -> Hsla {
        pick(0x34D399, 0x12A150)
    }
    pub fn warn() -> Hsla {
        pick(0xFBBF24, 0xC27803)
    }
    pub fn error() -> Hsla {
        pick(0xF87171, 0xDC2626)
    }
    /// `state.info`: informational badges (an update waiting).
    pub fn info() -> Hsla {
        pick(0x60A5FA, 0x2563EB)
    }
    pub fn canvas_selection() -> Hsla {
        rgb(0xFFFFFF).into()
    }
    pub fn canvas_selection_edge() -> Hsla {
        rgb(0x141414).into()
    }
    /// The part of a selected object that's outside its canvas (not in the picture): a faint
    /// fill and hatching within its outline.
    pub fn canvas_outside_fill() -> Hsla {
        rgba(0xFFFFFF0F).into()
    }
    pub fn canvas_outside_hatch() -> Hsla {
        rgba(0xFFFFFF38).into()
    }
    pub fn canvas_guide() -> Hsla {
        rgb(0xFF4FD8).into()
    }
    /// Safe-area overlays (`canvas.safe-area`).
    pub fn canvas_safe_area() -> Hsla {
        rgba(0xFFFFFF2E).into()
    }
    pub fn canvas_safe_area_fill() -> Hsla {
        rgba(0xFFFFFF14).into()
    }
    /// Rotate gizmo rings (the usual 3D-tool axis colours) and the ring in use.
    pub fn gizmo_x() -> Hsla {
        rgb(0xF0524F).into()
    }
    pub fn gizmo_y() -> Hsla {
        rgb(0x5FD068).into()
    }
    pub fn gizmo_z() -> Hsla {
        rgb(0x4F8BF0).into()
    }
    /// Prefab instances and assets.
    pub fn prefab() -> Hsla {
        pick(0x5AA9FF, 0x2F7FE0)
    }
    pub fn gizmo_active() -> Hsla {
        rgb(0xF5D547).into()
    }
    pub fn scrim() -> Hsla {
        if light() { rgba(0x00000040).into() } else { rgba(0x00000066).into() }
    }
    /// Washes over a panel, faint to strong: a lane's band, grid lines, guide lines (white on
    /// dark, ink on light).
    pub fn wash_faint() -> Hsla {
        if light() { rgba(0x00000009).into() } else { rgba(0xFFFFFF08).into() }
    }
    pub fn wash() -> Hsla {
        if light() { rgba(0x00000014).into() } else { rgba(0xFFFFFF14).into() }
    }
    pub fn wash_strong() -> Hsla {
        if light() { rgba(0x00000026).into() } else { rgba(0xFFFFFF22).into() }
    }
    /// The timeline's playhead, and the line where the pointer is.
    pub fn playhead() -> Hsla {
        pick(0xFFFFFF, 0x141414)
    }
    pub fn playhead_hover() -> Hsla {
        if light() { rgba(0x00000055).into() } else { rgba(0xFFFFFF60).into() }
    }
    /// The primary button's fill while hovered and pressed.
    pub fn accent_primary_hover() -> Hsla {
        pick(0xE6E6E6, 0x2C2C30)
    }
    pub fn accent_primary_active() -> Hsla {
        pick(0xD0D0D0, 0x3C3C42)
    }

    fn light() -> bool {
        super::is_light()
    }

    /// The dark theme's value, or the light theme's while it's in use.
    fn pick(dark: u32, light: u32) -> Hsla {
        rgb(if super::is_light() { light } else { dark }).into()
    }
}

static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CHOICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The light theme is in use.
pub fn is_light() -> bool {
    LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Uses `appearance` from now on (Settings › General): the system's, dark or light. Every window
/// draws again in it.
pub fn set_appearance(appearance: crate::prefs::Appearance, cx: &mut App) {
    use crate::prefs::Appearance;
    CHOICE.store(appearance as u8, std::sync::atomic::Ordering::Relaxed);
    native_appearance(appearance);
    let light = match appearance {
        Appearance::System => is_light_appearance(cx.window_appearance()),
        Appearance::Dark => false,
        Appearance::Light => true,
    };
    apply_theme(light, cx);
}

/// The system's appearance changed (seen by a window): followed when the choice is the system's.
pub fn system_appearance_changed(appearance: WindowAppearance, cx: &mut App) {
    if CHOICE.load(std::sync::atomic::Ordering::Relaxed) == crate::prefs::Appearance::System as u8 {
        let light = is_light_appearance(appearance);
        if light != is_light() {
            apply_theme(light, cx);
        }
    }
}

fn is_light_appearance(a: WindowAppearance) -> bool {
    matches!(a, WindowAppearance::Light | WindowAppearance::VibrantLight)
}

/// macOS draws its own parts (menus, the title bar's buttons, pickers, web pages' controls) in
/// the appearance chosen; the system's when it's the system's.
fn native_appearance(appearance: crate::prefs::Appearance) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};
        use objc2_foundation::NSString;
        let name = match appearance {
            crate::prefs::Appearance::System => None,
            crate::prefs::Appearance::Dark => Some("NSAppearanceNameDarkAqua"),
            crate::prefs::Appearance::Light => Some("NSAppearanceNameAqua"),
        };
        let (Some(app_class), Some(appearance_class)) =
            (AnyClass::get(c"NSApplication"), AnyClass::get(c"NSAppearance"))
        else {
            return;
        };
        unsafe {
            let app: *mut AnyObject = msg_send![app_class, sharedApplication];
            let named: *mut AnyObject = match name {
                Some(n) => msg_send![appearance_class, appearanceNamed: &*NSString::from_str(n)],
                None => std::ptr::null_mut(),
            };
            let _: () = msg_send![app, setAppearance: named];
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = appearance;
}

/// Applies Lightair's tokens, dark or light, to gpui-component's theme so standard controls
/// match, and draws every window again.
fn apply_theme(light: bool, cx: &mut App) {
    LIGHT.store(light, std::sync::atomic::Ordering::Relaxed);
    Theme::change(if light { ThemeMode::Light } else { ThemeMode::Dark }, None, cx);
    let theme = Theme::global_mut(cx);
    let c = &mut theme.colors;
    // Panels: a body, a header band above it, tabs in the band.
    c.background = tok::bg_panel();
    c.tab_bar = tok::bg_header();
    c.tab = tok::bg_header();
    c.tab_active = tok::bg_panel();
    c.tab_foreground = tok::text_tertiary();
    c.tab_active_foreground = tok::text();
    c.title_bar = tok::bg_app();
    c.title_bar_border = tok::border();
    c.sidebar = tok::bg_panel();
    c.sidebar_border = tok::border();
    c.popover = if light { rgb(0xFFFFFF).into() } else { tok::bg_raised() };
    c.popover_foreground = tok::text();
    c.list = tok::bg_panel();
    c.list_hover = tok::bg_raised();
    c.list_active = tok::bg_selected();
    c.secondary = tok::bg_raised();
    c.secondary_hover = tok::bg_selected();
    c.secondary_active = tok::border_strong();
    c.secondary_foreground = tok::text();
    c.muted = tok::bg_raised();
    c.input = tok::border_strong();
    c.accent = tok::bg_selected();
    c.accent_foreground = tok::text();
    c.foreground = tok::text();
    c.border = tok::border();
    c.muted_foreground = tok::text_secondary();
    c.button_primary = tok::accent_primary();
    c.button_primary_hover = tok::accent_primary_hover();
    c.button_primary_active = tok::accent_primary_active();
    c.button_primary_foreground = tok::text_inverse();
    c.button_danger = tok::live();
    c.button_danger_foreground = rgb(0xFFFFFF).into();
    theme.radius = px(6.);
    theme.radius_lg = px(10.);
    // The dock and other components draw from tokens built from these colours.
    theme.tokens = gpui_kit::component::ThemeTokens::from(&theme.colors);
    Theme::sync_base(cx);
    cx.refresh_windows();
}

/// A dock panel's header: its icon and name.
pub fn panel_title(icon_name: &str, label: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        // Colours come from the tab (active or not).
        .child(icon(icon_name).size(px(13.)))
        .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(label))
}

/// The band behind a dock panel's header.
pub fn panel_header_style() -> gpui_kit::component::dock::TitleStyle {
    gpui_kit::component::dock::TitleStyle { background: tok::bg_header(), foreground: tok::text() }
}

/// The chevron of something that folds: pointing right when `open` is 0, down at 1, and turned
/// between while it moves ([`motion::Eased`]).
pub fn disclosure(open: f32) -> Icon {
    icon("chevron-down").rotate(radians(-std::f32::consts::FRAC_PI_2 * (1.0 - open.clamp(0.0, 1.0))))
}

/// Lucide icons bundled by gpui-kit, referenced by file name.
pub fn icon(name: &str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// A shortcut written with ⌘ ("cmd-z") as this platform binds it: ⌘ on macOS, Ctrl elsewhere.
/// (Bindings are made once, at launch: the few rewritten strings live as long as the app.)
pub fn key(keys: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { keys } else { Box::leak(keys.replace("cmd-", "ctrl-").into_boxed_str()) }
}

/// The operating system, as people call it.
pub const OS: &str = if cfg!(windows) { "Windows" } else { "macOS" };
/// This computer, as people call it.
pub const MACHINE: &str = if cfg!(windows) { "PC" } else { "Mac" };
/// Where secrets are kept, as the system calls it.
pub const KEYCHAIN: &str = if cfg!(windows) { "Windows Credential Manager" } else { "Keychain" };
/// The fixed-width face for numbers and codes (every Windows has Consolas).
pub const MONO: &str = if cfg!(windows) { "Consolas" } else { "Menlo" };
/// A new text object's face.
pub const TEXT_FACE: &str = if cfg!(windows) { "Segoe UI" } else { "Helvetica Neue" };
/// [`keys_label`] for a fixed text, kept for the app's life (labels that must be `'static`).
pub fn keys_static(text: &'static str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static MADE: OnceLock<Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();
    match keys_label(text) {
        std::borrow::Cow::Borrowed(t) => t,
        std::borrow::Cow::Owned(made) => {
            let mut map = MADE.get_or_init(Default::default).lock().unwrap();
            map.entry(text).or_insert_with(|| Box::leak(made.into_boxed_str()))
        }
    }
}

/// Shortcuts as people write them on this computer: on a Mac as given ("⇧⌘Z"), elsewhere
/// spelled out ("Ctrl+Shift+Z"; ⌘ is Ctrl there, ⌥ Alt, ↩ Enter). Any text around them is kept.
pub fn keys_label(text: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") || !text.chars().any(|c| "⌘⌃⌥⇧↩⌫".contains(c)) {
        return std::borrow::Cow::Borrowed(text);
    }
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '⌘' | '⌃' => ctrl = true,
            '⌥' => alt = true,
            '⇧' => shift = true,
            _ => {
                if ctrl || alt || shift {
                    for (on, name) in [(ctrl, "Ctrl+"), (shift, "Shift+"), (alt, "Alt+")] {
                        if on {
                            out.push_str(name);
                        }
                    }
                    (ctrl, alt, shift) = (false, false, false);
                }
                match c {
                    '↩' => out.push_str("Enter"),
                    '⌫' => out.push_str("Backspace"),
                    '−' => out.push('-'),
                    _ => out.push(c),
                }
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Icon for a source type (docs/06-design-system.md, Iconography).
pub fn source_icon(kind: &str) -> &'static str {
    match kind {
        lightair_model::kinds::SCREEN => "monitor",
        lightair_model::kinds::CAMERA => "camera",
        "image_source" | "slideshow" => "image",
        "text_ft2_source_v2" => "type",
        "color_source_v3" => "square",
        "ffmpeg_source" | "vlc_source" => "clapperboard",
        "lightair_timer" => "timer",
        "lightair_web" => "globe",
        lightair_model::kinds::MIC | lightair_model::kinds::DESKTOP_AUDIO | lightair_model::kinds::APP_AUDIO => "mic",
        lightair_host::piair_voice::VOICE_KIND => "megaphone",
        lightair_host::guests::KIND => "user",
        _ => "layers",
    }
}

/// The house switch, green when on (34×20): its knob slides and its track's colour follows
/// ([`motion::FAST`]).
pub fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    switch_sized(id, on, 34., 20.)
}

/// [`switch`], smaller (30×18), for dense rows.
pub fn switch_small(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    switch_sized(id, on, 30., 18.)
}

fn switch_sized(id: impl Into<ElementId>, on: bool, w: f32, h: f32) -> Stateful<Div> {
    let id = id.into();
    let now = std::time::Instant::now();
    let knob = motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
    let t = knob.value(now);
    let size = h - 4.;
    div()
        .id(id)
        .flex_none()
        .w(px(w))
        .h(px(h))
        .rounded_full()
        .cursor_pointer()
        .bg(motion::mix_color(tok::border_strong(), tok::ok(), t))
        .child(div().size(px(size)).mt(px(2.)).ml(px(2. + (w - h) * t)).rounded_full().bg(rgb(0xFFFFFF)))
        .child(motion::ticking(knob.moving(now)))
}

/// Small square icon button (24×24 hit target).
pub fn icon_button(id: impl Into<ElementId>, name: &str, color: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(tok::bg_selected()))
        .child(icon(name).size(px(15.)).text_color(color))
}

/// A description as a tooltip, wrapped to a readable width: panels show the controls, and what
/// a control does is on hover rather than written under it.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| {
        let text = text.clone();
        gpui_kit::component::tooltip::Tooltip::element(move |_, _| div().max_w(px(280.)).child(text.clone())).build(window, cx)
    }
}

/// A small ⓘ beside a heading or label: its description on hover.
pub fn info(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).flex_none().child(icon("info").size(px(12.)).text_color(tok::text_tertiary())).tooltip(tip(text))
}
