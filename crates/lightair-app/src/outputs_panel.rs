//! The Outputs panel (docs/11-outputs-streaming-recording.md): recording, and the platforms to
//! go live on. Adding a destination starts from a platform (YouTube, Twitch, TikTok…), which
//! fills in its server (the nearest region where there are several), points at the page with
//! the stream key and picks the shape it wants.

use std::time::Instant;

use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{
    Canvas, Command, Destination, EncoderAdvanced, Encoding, Id, RateControl, StreamOptions, VideoEncoder, VideoProfile,
    Workspace,
};
use lightair_host::outputs::{OutputKey, OutputState, StreamProtocol, runtime};

use crate::platforms::{self, PLATFORMS, Platform, Region, Shape};
use crate::studio::Studio;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// What adaptive bitrate does, on hover.
const ADAPTIVE_TIP: &str = "On: the bitrate drops when the connection can't keep up, and rises again once it can. Off: it stays fixed, and a slow connection drops frames instead.";

/// What the Streaming encoder list is about, on hover.
const ENCODERS_TIP: &str = "Each encoder is another encode. Destinations with the same canvas, quality and audio share one: open a destination and pick under Shares encoder with.";

/// What sharing an encoder means, on hover.
const SHARING_TIP: &str = "Destinations with the same canvas, quality and audio share one encoder; each separate one is another encode. Pick a destination to take its settings.";

/// Adding a destination: first a platform, then its details.
enum Setup {
    Pick(Pick),
    Configure(Configure),
    /// Boxed: a destination's settings are much larger than the other steps.
    Edit(Box<Edit>),
}

/// The platform picker: its search field.
struct Pick {
    search: Entity<InputState>,
    _changes: Subscription,
}

/// A destination's own settings.
struct Edit {
    id: Id,
    platform: &'static Platform,
    name: Entity<InputState>,
    /// Index into the platform's servers, or `None` for the typed address.
    server: Option<usize>,
    server_input: Entity<InputState>,
    /// A new key; empty keeps the saved one.
    key: Entity<InputState>,
    /// The channel whose chat is read (empty: none).
    chat: Entity<InputState>,
    canvas: Option<Id>,
    /// `None`: Automatic.
    encoding: Option<Encoding>,
    /// Its sound (`None`: the master), and Twitch's VOD track (`None`: none).
    audio_mix: Option<Id>,
    vod_mix: Option<Id>,
    /// How the connection is run (adaptive bitrate).
    options: StreamOptions,
    /// Signed in officially on its platform (its own key can be fetched).
    official_in: bool,
    /// Signing in was started here: once signed in, the key is the account's.
    asked_sign_in: bool,
    error: Option<String>,
    /// Closed with changes not saved: the footer asks whether to save them.
    asking_to_close: bool,
    /// The Quality card's Advanced section is open.
    advanced_open: bool,
    /// The backup stream's server and key (a new key; empty keeps the saved one).
    backup_server: Entity<InputState>,
    backup_key: Entity<InputState>,
    /// An SRT listener's passphrase.
    srt_pass: Entity<InputState>,
}

/// Asks the window to open Settings at its Recording page.
pub struct OpenRecordingSettings;

struct Configure {
    platform: &'static Platform,
    /// Index into the platform's servers (when it has a list).
    server: usize,
    /// The pasted server address (when it hasn't).
    server_input: Entity<InputState>,
    key: Entity<InputState>,
    /// The channel whose chat is read (empty: none).
    chat: Entity<InputState>,
    canvas: Option<Id>,
    /// Where its key comes from: signed in officially, its account's; else pasted.
    account_key: lightair_model::AccountKey,
    /// Signed in officially on its platform.
    official_in: bool,
    /// Signing in was started here: once signed in, the key is the account's.
    asked_sign_in: bool,
    error: Option<String>,
    /// A vertical canvas was asked for: pick it once it exists.
    want_vertical: bool,
}

/// Asks the window to add a vertical canvas (reframing every scene into it).
pub struct AddVerticalCanvas;

type SignIn = (String, Box<dyn lightair_live::pages::Page>, std::sync::Arc<std::sync::atomic::AtomicBool>);

pub struct OutputsPanel {
    studio: Entity<Studio>,
    setup: Option<Setup>,
    focus: FocusHandle,
    /// Signed in on each platform (for sending chat), as last looked up.
    signed_in: std::collections::HashMap<String, bool>,
    /// What bringing a sign-in over from a browser said.
    import_note: Option<String>,
    /// Platforms looked up already (or being).
    asked: std::cell::RefCell<std::collections::HashSet<String>>,
    /// A sign-in window open: its platform, the page, and whether it was closed.
    sign_in: Option<SignIn>,
    /// The list of which destinations share an encoder is showing.
    encoders_open: bool,
    /// The Dual Format card's caps shown (its More).
    dual_more: bool,
    /// The destination dialog's scrolling (a screenshot hook scrolls it to the end).
    dialog_scroll: ScrollHandle,
    /// Official sign-ins, shared with Settings › Connections.
    sign_ins: Entity<crate::sign_in::SignIns>,
    /// The window the dialog is in (to show the account's chat channel once signed in).
    window: Option<AnyWindowHandle>,
    /// What it showed of the studio when last drawn (`Studio::outputs_seen`): drawn again only
    /// when that changes.
    seen: u64,
    /// Which live destinations share an encoder, as the engine last said (asked without
    /// waiting while drawn live), and whether it's being asked.
    share_groups: Option<Vec<Vec<Id>>>,
    share_asked: bool,
}

pub fn elapsed(since: Instant) -> String {
    let s = since.elapsed().as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// A row's state in words; a stream trying to get back counts down to its next try.
fn status_of(st: &lightair_host::outputs::OutputStatus) -> (String, Hsla) {
    match (&st.state, st.reconnect) {
        (OutputState::Reconnecting { .. }, Some(r)) => (reconnect_text(&r), tok::warn()),
        // a delayed stream keeps sending what it held back
        (OutputState::Stopping, _) if st.delay_s > 0 && st.stopping_since.is_some() => {
            let left = (st.delay_s as u64).saturating_sub(st.stopping_since.map_or(0, |t| t.elapsed().as_secs()));
            (format!("Ending in {left} s"), tok::text_secondary())
        }
        (state, _) => status_text(state),
    }
}

/// "Retrying in 8 s · try 3 of 20".
fn reconnect_text(r: &lightair_host::outputs::ReconnectInfo) -> String {
    let secs = r.seconds_left();
    let when = if secs == 0 { "Retrying now".to_string() } else { format!("Retrying in {secs} s") };
    if r.retries > 0 { format!("{when} · try {} of {}", r.attempt.min(r.retries), r.retries) } else { when }
}

fn status_text(state: &OutputState) -> (String, Hsla) {
    match state {
        OutputState::Idle => ("Off".into(), tok::text_tertiary()),
        OutputState::Starting => ("Starting…".into(), tok::warn()),
        OutputState::Active { since } => (elapsed(*since), tok::live()),
        OutputState::Reconnecting { .. } => ("Reconnecting…".into(), tok::warn()),
        OutputState::Stopping => ("Stopping…".into(), tok::text_secondary()),
        OutputState::Failed(_) => ("Failed".into(), tok::error()),
    }
}

/// "6 Mbps · 1080p" for an encoder's settings: bitrate and picture height, after the codec when
/// it isn't H.264 ("HEVC · 9 Mbps · 1440p").
fn encoder_spec(cfg: &lightair_host::outputs::EncoderConfig, canvas: &Canvas) -> String {
    let (_, h) = cfg.scaled.unwrap_or((canvas.width, canvas.height));
    let codec = if cfg.video_encoder.contains("hevc") {
        "HEVC · "
    } else if cfg.video_encoder.contains("av1") {
        "AV1 · "
    } else {
        ""
    };
    format!("{codec}{} Mbps · {h}p", mbps(cfg.video_bitrate_kbps))
}

/// "Apple hardware · H.264 · adaptive bitrate": the rest of an encoder's settings, on hover.
fn encoder_detail(cfg: &lightair_host::outputs::EncoderConfig) -> String {
    let codec = if cfg.video_encoder.contains("hevc") {
        "HEVC"
    } else if cfg.video_encoder.contains("av1") {
        "AV1"
    } else {
        "H.264"
    };
    format!(
        "{} · {codec} · {} bitrate",
        lightair_host::outputs::encoder_maker(&cfg.video_encoder),
        if cfg.adaptive { "adaptive" } else { "fixed" }
    )
}

/// "6" or "4.5": a bitrate in Mbps, whole when it is.
fn mbps(kbps: u32) -> String {
    let m = kbps as f32 / 1000.0;
    if (m - m.round()).abs() < 0.05 { format!("{}", m.round() as u32) } else { format!("{m:.1}") }
}

/// "4.5 of 6 Mbps" for an adaptive bitrate that has stepped down from its target.
fn bitrate_step(current_kbps: u32, target_kbps: u32) -> String {
    format!("{} of {} Mbps", mbps(current_kbps), mbps(target_kbps))
}

/// "rtmp://live.twitch.tv/app" → "live.twitch.tv"
fn host_of(server: &str) -> String {
    server.split("://").nth(1).unwrap_or(server).split(['/', ':']).next().unwrap_or(server).to_string()
}

/// "16:9", "9:16", "1:1" for a canvas.
fn aspect_label(f: &Canvas) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let g = gcd(f.width, f.height).max(1);
    format!("{}:{}", f.width / g, f.height / g)
}

/// The canvas after `current` in the workspace's list (wrapping), for the badge's click.
fn next_canvas(workspace: &Workspace, current: Option<Id>) -> Option<Id> {
    let cur = current.unwrap_or(workspace.primary_canvas().id);
    let i = workspace.canvases.iter().position(|f| f.id == cur).unwrap_or(0);
    let next = &workspace.canvases[(i + 1) % workspace.canvases.len()];
    (next.id != workspace.primary_canvas().id).then_some(next.id)
}

fn canvas_badge(id: impl Into<ElementId>, workspace: &Workspace, canvas: Option<Id>) -> Stateful<Div> {
    let f = canvas.and_then(|id| workspace.canvas(id)).unwrap_or(workspace.primary_canvas());
    div()
        .id(id)
        .px_1p5()
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(tok::border_strong())
        .text_size(px(10.))
        .font_family(crate::ui::MONO)
        .text_color(tok::text_secondary())
        .when(workspace.canvases.len() > 1, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_selected())))
        .child(aspect_label(f))
}

/// A landscape-only platform pointed at a vertical canvas: what to say, and the landscape canvas
/// to send instead (`Some(None)`: the primary; `None`: there's no landscape canvas to offer).
fn landscape_mismatch(p: &Platform, workspace: &Workspace, chosen: Option<Id>) -> Option<(String, Option<Option<Id>>, String)> {
    let f = chosen.and_then(|id| workspace.canvas(id)).unwrap_or(workspace.primary_canvas());
    if p.shape != Shape::Landscape || p.id == "custom" || f.width >= f.height {
        return None;
    }
    let primary = workspace.primary_canvas().id;
    let landscape = workspace.canvases.iter().find(|c| c.width >= c.height);
    let text = format!(
        "{} shows landscape video: the {} canvas would play with bars on computers and TVs.",
        p.name,
        f.name.to_lowercase()
    );
    Some((
        text,
        landscape.map(|c| (c.id != primary).then_some(c.id)),
        landscape.map_or_else(String::new, |c| format!("Send {} instead", c.name)),
    ))
}

/// A canvas note under a destination's canvas choice: an icon, what's wrong, its fix.
fn canvas_note(icon: &str, text: String, fix: Option<Button>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .p_2p5()
        .rounded(px(8.))
        .bg(tok::bg_app())
        .child(ui::icon(icon).flex_none().size(px(14.)).text_color(tok::warn()))
        .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(text))
        .children(fix.map(|b| b.flex_none()))
}

/// A platform's badge: its colour with its logo (or a short mark).
pub fn badge(p: &Platform, size: f32) -> Div {
    let light = matches!(p.id, "kick" | "chzzk");
    let ink: Hsla = if light { rgb(0x0B0B0C).into() } else { rgb(0xFFFFFF).into() };
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.24))
        .bg(rgb(p.color))
        .border_1()
        .border_color(rgba(0xFFFFFF22))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.4))
        .font_weight(FontWeight::BOLD)
        .text_color(ink)
        .map(|d| match (p.logo, p.id) {
            (Some(logo), _) => d.child(ui::icon(logo).size(px(size * 0.58)).text_color(ink)),
            (None, "custom") => d.child(ui::icon("server").size(px(size * 0.5)).text_color(ink)),
            (None, _) => d.child(p.mark),
        })
}

fn section_label(text: &'static str) -> Div {
    div()
        .px_3()
        .pt_3()
        .pb_1()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tok::text_tertiary())
        .child(text)
}

/// A form row: its name on the left (an ⓘ with its meaning, when it has one), the control on
/// the right (segmented controls hug their choices; inputs and dropdowns fill the row).
/// The chat channel field: what to type for the platform, filled with `value`. Signed in
/// officially, an empty field reads the account's own channel, which its placeholder names.
/// The chat field's hint: the signed-in account's channel, or what to type.
fn chat_hint(platform: &Platform) -> SharedString {
    match platforms::own_chat_channel(platform.id) {
        Some(own) => format!("{own} (your account)").into(),
        None => lightair_live::channel_hint(platform.id).unwrap_or("Channel").into(),
    }
}

/// Whether the platform's key can come from an account signed in here (this copy has its app).
fn can_sign_in(platform: &str) -> bool {
    crate::keys::offers_account_key(platform) && lightair_live::oauth::available(crate::sign_in::provider(platform))
}

/// The name its sign-in goes by (YouTube Shorts signs in to YouTube).
fn provider_name(p: &Platform) -> &'static str {
    match crate::sign_in::provider(p.id) {
        "youtube" => "YouTube",
        "twitch" => "Twitch",
        "kick" => "Kick",
        "x" => "X",
        _ => p.name,
    }
}

fn chat_input(platform: &Platform, value: Option<&str>, window: &mut Window, cx: &mut Context<OutputsPanel>) -> Entity<InputState> {
    let hint = chat_hint(platform);
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
    if let Some(v) = value {
        let v = v.to_string();
        input.update(cx, |i, cx| i.set_value(v, window, cx));
    }
    input
}

/// The destination as its editor has it now: `old` with the draft's changes (the key aside,
/// which is kept in the Keychain).
fn edited(e: &Edit, old: &Destination, cx: &App) -> Destination {
    let server = match e.server.and_then(|i| e.platform.servers.get(i)) {
        Some((_, url)) => url.to_string(),
        None => e.server_input.read(cx).value().trim().to_string(),
    };
    let name = e.name.read(cx).value().trim().to_string();
    let mut options = e.options.clone();
    if let Some(b) = &mut options.backup {
        b.server = e.backup_server.read(cx).value().trim().to_string();
    }
    // an SRT listener has no server to call: its port is its address
    let server = match &options.srt_listen {
        Some(l) => format!("srt://0.0.0.0:{}", l.port),
        None => server,
    };
    Destination {
        name: if name.is_empty() { old.name.clone() } else { name },
        server,
        canvas: e.canvas,
        encoding: e.encoding,
        audio_mix: e.audio_mix,
        vod_mix: e.vod_mix,
        options,
        chat: Some(e.chat.read(cx).value().trim().to_string()).filter(|c| !c.is_empty()),
        ..old.clone()
    }
}

/// This computer's address on the network, for an SRT listener's players to connect to (the
/// first connection that's up; "localhost" when there is none).
fn lan_address() -> String {
    lightair_platform::net::interfaces()
        .into_iter()
        .find_map(|i| match i.address {
            std::net::IpAddr::V4(a) if !a.is_link_local() => Some(a.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "localhost".into())
}

/// A sheet's footer, pinned under what scrolls: a note or question at the left, its buttons at
/// the right.
fn sheet_footer(note: Option<Div>, buttons: Vec<AnyElement>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_3()
        .border_t_1()
        .border_color(tok::border())
        .child(div().flex_1().min_w_0().children(note))
        .children(buttons)
}

fn form_row(name: &'static str, tip: Option<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(28.))
        .child(
            div()
                .w(px(108.))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .children(tip.map(|t| ui::info(name, t))),
        )
        .child(div().flex_1().min_w_0().flex().items_center().child(control))
}

/// A card of form rows under a small title.
fn form_card(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2p5()
        .p_3p5()
        .rounded(px(10.))
        .bg(tok::bg_raised())
        .border_1()
        .border_color(tok::border())
        .child(div().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(title.to_uppercase()))
}

thread_local! {
    /// The step of the sheet last drawn (its revealed blocks start again on a new one).
    static SHEET_STEP: std::cell::Cell<Option<(u8, u64)>> = const { std::cell::Cell::new(None) };
    /// The settings a revealed block last held, to close on.
    static LAST_ENCODING: std::cell::Cell<Option<Encoding>> = const { std::cell::Cell::new(None) };
    static LAST_DELAY: std::cell::Cell<Option<lightair_model::StreamDelay>> = const { std::cell::Cell::new(None) };
    static LAST_BACKUP: std::cell::Cell<Option<(u32, bool)>> = const { std::cell::Cell::new(None) };
}

/// A segment's look as it's chosen or let go: 1 chosen, 0 not, easing between.
fn lit(id: &ElementId, on: bool) -> (f32, bool) {
    let now = Instant::now();
    let e = ui::motion::remembered(id, if on { 1.0 } else { 0.0 }, now);
    (e.value(now), e.moving(now))
}

/// `opacity` easing to its value for `id` (a row dimmed when it's off).
fn dimmed(id: &ElementId, opacity: f32) -> (f32, bool) {
    let now = Instant::now();
    let e = ui::motion::remembered(&ElementId::Name(format!("dim-{id}").into()), opacity, now);
    (e.value(now), e.moving(now))
}

/// Choices side by side in one well (a segmented control)...
fn segments() -> Div {
    div().min_w_0().flex().flex_wrap().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(tok::bg_app())
}

/// ...and one of them.
fn segment(id: impl Into<ElementId>, text: impl Into<SharedString>, on: bool, enabled: bool) -> Stateful<Div> {
    let id = id.into();
    let (l, moving) = lit(&id, on);
    div()
        .id(id)
        .px_2p5()
        .h(px(24.))
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(5.))
        .text_size(px(12.))
        .bg(tok::bg_selected().opacity(l))
        .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), l))
        .when(on, |d| d.font_weight(FontWeight::MEDIUM))
        .when(!on && enabled, |d| d.cursor_pointer().hover(|d| d.text_color(tok::text())))
        .when(!enabled, |d| d.opacity(0.4).text_color(tok::text_tertiary()))
        .min_w_0()
        .child(div().min_w_0().truncate().child(text.into()))
        .child(div().absolute().child(ui::motion::ticking(moving)))
}

fn toggle(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    crate::ui::switch_small(id, on)
}

/// A short mono summary of the Advanced settings, for the closed row ("CBR · High · 2 B-frames").
fn advanced_summary(adv: &EncoderAdvanced, hevc: bool, bframes_shown: bool, default_bframes: u8) -> String {
    let rate = match adv.rate_control.unwrap_or(RateControl::Cbr) {
        RateControl::Cqp { q } => format!("CQP {q}"),
        r => r.label().to_string(),
    };
    let profile = adv.profile.unwrap_or(if hevc { VideoProfile::Main } else { VideoProfile::High }).label();
    let mut parts = vec![rate, profile.to_string()];
    if let Some(level) = adv.level {
        parts.push(EncoderAdvanced::level_label(level));
    }
    if bframes_shown {
        let b = adv.bframes.unwrap_or(default_bframes);
        parts.push(match b {
            0 => "no B-frames".to_string(),
            // VideoToolbox takes B-frames on or off, not a count
            _ if cfg!(target_os = "macos") => "B-frames".to_string(),
            1 => "1 B-frame".to_string(),
            b => format!("{b} B-frames"),
        });
    }
    parts.join(" · ")
}

impl OutputsPanel {
    /// The Quality card's Advanced row: closed, a summary of what's set; open, rate control,
    /// B-frames, profile and level (docs/plans/encoder-settings.md).
    fn advanced_section(
        &self,
        e: &Edit,
        enc: Encoding,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let me = cx.entity().downgrade();
        // change the dialog's draft encoding
        let set = move |f: Box<dyn Fn(&mut Encoding)>| {
            let me = me.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                if let Some(me) = me.upgrade() {
                    me.update(cx, |this, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup
                            && let Some(enc) = &mut e.encoding
                        {
                            f(enc);
                        }
                        cx.notify();
                    });
                }
            }
        };
        let p = e.platform;
        let adv = enc.advanced;
        let hevc = enc.encoder == VideoEncoder::Hevc;
        // B-frames go over RTMP only, and not to a platform that takes none
        let address = match e.server.and_then(|i| p.servers.get(i)) {
            Some((_, url)) => url.to_string(),
            None => e.server_input.read(cx).value().to_string(),
        };
        let rtmp = matches!(StreamProtocol::of(&address), Some(StreamProtocol::Rtmp) | None);
        let bframes_shown = rtmp && p.bframes;
        let rate = adv.rate_control.unwrap_or(RateControl::Cbr);
        let open = e.advanced_open;
        let chip = |id: (&'static str, usize), text: String, on: bool, enabled: bool| segment(id, text, on, enabled);

        // Rate control: CBR, VBR, CQP (a platform that needs CBR keeps it)
        let mut rates = segments();
        for (i, r) in [RateControl::Cbr, RateControl::Vbr { max_kbps: None }, RateControl::Cqp { q: RateControl::DEFAULT_CQ }]
            .into_iter()
            .enumerate()
        {
            let on = std::mem::discriminant(&rate) == std::mem::discriminant(&r);
            let ok = !p.cbr || r == RateControl::Cbr;
            let mut c = chip(("edit-rate", i), r.label().to_string(), on, ok);
            if ok && !on {
                // CBR is a stream's own: kept as the default rather than written out
                let pick = (r != RateControl::Cbr).then_some(r);
                c = c.on_click(set(Box::new(move |e| e.advanced.rate_control = pick)));
            }
            rates = rates.child(c);
        }
        let rate_tip: SharedString = if p.cbr {
            format!("{} needs a constant bitrate, so Rate control stays on CBR.", p.name).into()
        } else {
            "CBR keeps the bitrate steady: what live platforms expect. VBR lets it rise for busy scenes and fall for calm ones. CQP holds the quality and lets the bitrate follow.".into()
        };
        // a number with − and + beside it
        fn stepper(
            id: &'static str,
            text: String,
            down: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
            up: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        ) -> Div {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Button::new((id, 0usize)).icon(ui::icon("minus")).xsmall().ghost().on_click(down))
                .child(div().flex_none().w(px(84.)).text_center().text_size(px(12.)).font_family(crate::ui::MONO).child(text))
                .child(Button::new((id, 1usize)).icon(ui::icon("plus")).xsmall().ghost().on_click(up))
        }
        let max_kbps = match rate {
            RateControl::Vbr { max_kbps } => max_kbps.unwrap_or(enc.bitrate_kbps * 3 / 2),
            _ => enc.bitrate_kbps * 3 / 2,
        };
        let max_row = {
            let step = move |delta: i64| {
                Box::new(move |e: &mut Encoding| {
                    let now = match e.advanced.rate_control {
                        Some(RateControl::Vbr { max_kbps: Some(m) }) => m,
                        _ => e.bitrate_kbps * 3 / 2,
                    };
                    let max = (now as i64 + delta).clamp(e.bitrate_kbps as i64, 100_000) as u32;
                    e.advanced.rate_control = Some(RateControl::Vbr { max_kbps: Some(max) });
                }) as Box<dyn Fn(&mut Encoding)>
            };
            stepper("edit-vbr-max", format!("{:.1} Mbps", max_kbps as f32 / 1000.0), set(step(-500)), set(step(500)))
        };
        let cq = match rate {
            RateControl::Cqp { q } => q,
            _ => RateControl::DEFAULT_CQ,
        };
        let cq_row = {
            let step = move |delta: i16| {
                Box::new(move |e: &mut Encoding| {
                    let now = match e.advanced.rate_control {
                        Some(RateControl::Cqp { q }) => q,
                        _ => RateControl::DEFAULT_CQ,
                    };
                    let (lo, hi) = (*RateControl::CQ_RANGE.start(), *RateControl::CQ_RANGE.end());
                    let q = (now as i16 + delta).clamp(lo as i16, hi as i16) as u8;
                    e.advanced.rate_control = Some(RateControl::Cqp { q });
                }) as Box<dyn Fn(&mut Encoding)>
            };
            stepper("edit-cq", format!("CQ {cq}"), set(step(-1)), set(step(1)))
        };
        // B-frames: 0 to 2 for a stream (macOS: off or on, VideoToolbox's own count)
        let default_b = 2u8;
        let choices: &[(u8, &str)] =
            if cfg!(target_os = "macos") { &[(0, "Off"), (2, "On")] } else { &[(0, "0"), (1, "1"), (2, "2")] };
        let mut bframes = segments();
        for (i, &(b, text)) in choices.iter().enumerate() {
            let on = if cfg!(target_os = "macos") {
                (adv.bframes.unwrap_or(default_b) > 0) == (b > 0)
            } else {
                adv.bframes.unwrap_or(default_b) == b
            };
            bframes = bframes.child(
                chip(("edit-bframes", i), text.to_string(), on, true)
                    .on_click(set(Box::new(move |e| e.advanced.bframes = (b != default_b).then_some(b)))),
            );
        }
        // VideoToolbox sets HEVC's level itself
        let level_shown = !(hevc && cfg!(target_os = "macos"));
        // Profile: Auto (and what it picks), then what the codec has
        let auto_profile = if hevc { VideoProfile::Main } else { VideoProfile::High };
        let profiles: Vec<VideoProfile> = if hevc {
            vec![VideoProfile::Main, VideoProfile::Main10]
        } else {
            vec![VideoProfile::Baseline, VideoProfile::Main, VideoProfile::High]
        };
        let profile_label = match adv.profile.filter(|p| profiles.contains(p)) {
            Some(p) => p.label().to_string(),
            None => format!("Auto · {}", auto_profile.label()),
        };
        let profile_set = set.clone();
        let profile_menu = Button::new("edit-profile")
            .label(profile_label)
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(
                    PopupMenuItem::new(format!("Auto · {}", auto_profile.label()))
                        .on_click(profile_set(Box::new(|e| e.advanced.profile = None))),
                );
                for p in profiles.iter().copied() {
                    menu = menu.item(
                        PopupMenuItem::new(p.label()).on_click(profile_set(Box::new(move |e| e.advanced.profile = Some(p)))),
                    );
                }
                menu
            });
        let level_label = adv.level.map_or("Auto".to_string(), EncoderAdvanced::level_label);
        let level_set = set.clone();
        let level_menu = Button::new("edit-level").label(level_label).small().outline().dropdown_caret(true).dropdown_menu(
            move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::new("Auto").on_click(level_set(Box::new(|e| e.advanced.level = None))));
                for l in EncoderAdvanced::LEVELS.into_iter().filter(|l| *l <= 52) {
                    menu = menu.item(
                        PopupMenuItem::new(EncoderAdvanced::level_label(l))
                            .on_click(level_set(Box::new(move |e| e.advanced.level = Some(l)))),
                    );
                }
                menu
            },
        );
        let reset = Button::new("edit-advanced-reset")
            .label("Reset to defaults")
            .xsmall()
            .ghost()
            .disabled(adv.is_default())
            .on_click(set(Box::new(|e| e.advanced = EncoderAdvanced::default())));

        // the row that opens it: its name, ⓘ, the summary and a chevron turning with it
        let now = Instant::now();
        let turn = ui::motion::remembered(&ElementId::Name("edit-advanced-chevron".into()), if open { 1.0 } else { 0.0 }, now);
        let (t, moving) = (turn.value(now), turn.moving(now));
        let header = div()
            .id("edit-advanced")
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(28.))
            .cursor_pointer()
            .child(
                div()
                    .w(px(108.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Advanced"))
                    .child(ui::info(
                        "edit-advanced-info",
                        "Rate control, B-frames, profile and level. The defaults suit every platform; change them if a platform or a hardware decoder asks.",
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .font_family(crate::ui::MONO)
                    .text_color(tok::text_tertiary())
                    .child(advanced_summary(&adv, hevc, bframes_shown, default_b)),
            )
            .child(div().flex_none().child(ui::disclosure(t).size(px(12.)).text_color(tok::text_tertiary())))
            .child(div().absolute().child(ui::motion::ticking(moving)))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(Setup::Edit(e)) = &mut this.setup {
                    e.advanced_open = !e.advanced_open;
                }
                cx.notify();
            }));
        let vbr = matches!(rate, RateControl::Vbr { .. });
        let cqp = matches!(rate, RateControl::Cqp { .. });
        let body = move || {
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(form_row("Rate control", Some(rate_tip), rates))
                .child(ui::motion::reveal("edit-vbr-max-row", 10., vbr, move || {
                    form_row("Max bitrate", Some("The highest the bitrate may rise to. The Bitrate above is the average.".into()), max_row)
                }))
                .child(ui::motion::reveal("edit-cq-row", 10., cqp, move || {
                    form_row("Quality", Some("Around 18 looks lossless to most eyes, 28 is a small file. Steps of 1.".into()), cq_row)
                }))
                .when(bframes_shown, |d| {
                    d.child(form_row(
                        "B-frames",
                        Some("More B-frames compress better and add a little delay. Streams: 0 to 2.".into()),
                        bframes,
                    ))
                })
                .child(form_row(
                    "Profile",
                    Some("Main, High, and so on. Auto picks what the encoder and the platform allow.".into()),
                    profile_menu,
                ))
                .when(level_shown, |d| d.child(form_row("Level", None, level_menu)))
                .child(div().flex().justify_end().child(reset))
        };
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(div().h(px(1.)).bg(tok::border()))
            .child(header)
            .child(ui::motion::reveal("edit-advanced-body", 10., open, body))
            .into_any_element()
    }

    /// Looks up (off the main thread) whether `platform` is signed in.
    fn check_signed_in(&self, platform: &str, cx: &mut Context<Self>) {
        self.asked.borrow_mut().insert(platform.to_string());
        let p = platform.to_string();
        cx.spawn(async move |this, cx| {
            let q = p.clone();
            let yes = cx.background_executor().spawn(async move { lightair_live::accounts::signed_in(&q) }).await;
            let _ = this.update(cx, |this, cx| {
                this.signed_in.insert(p, yes);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the platform's sign-in page in a window; looks again when it's closed.
    fn open_sign_in(&mut self, platform: &str, cx: &mut Context<Self>) {
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = closed.clone();
        match lightair_live::accounts::sign_in(platform, std::sync::Arc::new(move || flag.store(true, std::sync::atomic::Ordering::Release))) {
            Ok(page) => {
                self.sign_in = Some((platform.to_string(), page, closed));
                let p = platform.to_string();
                cx.spawn(async move |this, cx| {
                    // the session before (to tell a new sign-in from the one already there)
                    let q = p.clone();
                    let before = cx.background_executor().spawn(async move { lightair_live::accounts::session(&q) }).await;
                    let mut ticks = 0u32;
                    loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                        ticks += 1;
                        // signed in now: the window has done its job
                        let mut signed = false;
                        if ticks.is_multiple_of(2) {
                            let q = p.clone();
                            let now = cx.background_executor().spawn(async move { lightair_live::accounts::session(&q) }).await;
                            signed = now.is_some() && now != before;
                        }
                        let done = this
                            .update(cx, |this, cx| {
                                let closed = this.sign_in.as_ref().is_none_or(|(_, _, c)| c.load(std::sync::atomic::Ordering::Acquire));
                                let finished = closed || signed;
                                // (dropping the page closes its window)
                                if finished && let Some((p, _, _)) = this.sign_in.take() {
                                    if signed {
                                        this.signed_in.insert(p.clone(), true);
                                    }
                                    this.check_signed_in(&p, cx);
                                }
                                finished
                            })
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(e) => tracing::warn!(%e, "sign in"),
        }
        cx.notify();
    }

    /// Brings the sign-in over from a browser on this Mac (when Lightair's own window can't do
    /// it: a passkey with Touch ID).
    fn import_button(&self, platform: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let browsers = crate::browser_import::installed();
        if browsers.is_empty() || crate::browser_import::domains(platform).is_empty() {
            return None;
        }
        let me = cx.entity().downgrade();
        let p = platform.to_string();
        Some(
            Button::new("sign-in-import")
                .flex_none()
                .label("Use my browser's")
                .small()
                .ghost()
                .dropdown_menu(move |mut menu, _, _| {
                    for b in &browsers {
                        let (me, p, b) = (me.clone(), p.clone(), *b);
                        menu = menu.item(PopupMenuItem::new(format!("{b}: its {p} sign-in")).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| this.import_sign_in(b, &p, cx));
                            }
                        }));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    fn import_sign_in(&mut self, browser: &'static str, platform: &str, cx: &mut Context<Self>) {
        let p = platform.to_string();
        self.import_note = Some(if cfg!(windows) { format!("Reading {browser}'s sign-in…") } else { format!("Asking macOS for {browser}'s key…") });
        cx.spawn(async move |this, cx| {
            let q = p.clone();
            let result = cx.background_executor().spawn(async move { crate::browser_import::import(browser, &q) }).await;
            let _ = this.update(cx, |this, cx| {
                this.import_note = Some(match result {
                    Ok(_) => format!("Signed in with {browser}'s sign-in"),
                    Err(e) => e,
                });
                this.check_signed_in(&p, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// "Sending": signed in or not, and the button to sign in (platforms Lightair can send to).
    /// Signed in officially (`official`), chat sends through that account: nothing to sign in to.
    fn sending_row(&self, platform: &'static str, official: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if official && let Some(who) = crate::sign_in::account_name(platform) {
            return Some(
                form_row(
                    "Sending",
                    Some("Chat commands, automations and replies send as the account you signed in with (Settings › Connections).".into()),
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child(div().flex_none().child("As"))
                        .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child(who))
                        .into_any_element(),
                )
                .into_any_element(),
            );
        }
        let account = lightair_live::accounts::account(platform)?;
        let key = account.platform.to_string();
        if !self.asked.borrow().contains(&key) {
            self.check_signed_in(&key, cx);
        }
        let yes = self.signed_in.get(&key).copied().unwrap_or(false);
        let open = self.sign_in.as_ref().is_some_and(|(p, _, _)| *p == key);
        let label = if open { "Finish in the window, then close it" } else if yes { "Sign in again" } else { "Sign in to send" };
        let status = div()
            .flex_1()
            .min_w_0()
            .text_size(px(12.))
            .text_color(if yes { tok::ok() } else { tok::text_tertiary() })
            .child(self.import_note.clone().unwrap_or_else(|| if yes { "Signed in".into() } else { "Not signed in".into() }));
        let k = key.clone();
        Some(
            form_row(
                "Sending",
                Some("Sign in on the platform's own page, in a Lightair window: chat commands, automations and replies then send as you.".into()),
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(status)
                    .child(Button::new("sign-in").flex_none().label(label).small().outline().disabled(open).on_click(cx.listener(move |this, _, _, cx| this.open_sign_in(&k, cx))))
                    .children(self.import_button(&key, cx))
                    .into_any_element(),
            )
            .into_any_element(),
        )
    }

    pub fn new(studio: Entity<Studio>, sign_ins: Entity<crate::sign_in::SignIns>, cx: &mut Context<Self>) -> Self {
        cx.observe(&studio, |this: &mut Self, studio, cx| {
            let seen = studio.read(cx).outputs_seen();
            if std::mem::replace(&mut this.seen, seen) != seen {
                cx.notify();
            }
        })
        .detach();
        // signed-in accounts and browsers found again
        crate::slow::watch(cx);
        cx.observe(&sign_ins, |this, _, cx| this.sign_ins_changed(cx)).detach();
        // a Twitch destination on Automatic: measure the ingests now, so going live doesn't wait
        if studio.read(cx).workspace().outputs.destinations.iter().any(|d| platforms::is_auto(&d.server)) {
            platforms::warm_twitch_auto();
        }
        // elapsed times, sizes and the recording drive, twice a second while a recording, a
        // stream runs (the virtual camera shows none here)
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                let alive = this.update(cx, |this, cx| {
                    let busy = runtime().any_recording_running()
                        || runtime().any_stream_running()
                        || this.studio.read(cx).studio_take_elapsed().is_some();
                    if busy {
                        cx.notify()
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let seen = studio.read(cx).outputs_seen();
        Self { studio, setup: None, focus: cx.focus_handle(), signed_in: Default::default(), asked: Default::default(), sign_in: None, import_note: None, encoders_open: false, dual_more: false, dialog_scroll: ScrollHandle::new(), sign_ins, window: None, seen, share_groups: None, share_asked: false }
    }

    /// Asks the engine which live destinations share an encoder, without waiting: drawn again
    /// if the answer changed.
    fn ask_share_groups(&mut self, cx: &mut Context<Self>) {
        if self.share_asked {
            return;
        }
        self.share_asked = true;
        let (tx, rx) = futures_channel::oneshot::channel();
        self.studio.read(cx).engine().post(move |s| {
            let _ = tx.send(s.outputs.stream_share_groups());
        });
        cx.spawn(async move |this, cx| {
            let groups = rx.await.ok();
            let _ = this.update(cx, |this, cx| {
                this.share_asked = false;
                if groups.is_some() && this.share_groups != groups {
                    this.share_groups = groups;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Signs in to the dialog's platform, from the dialog (the flow Settings › Connections uses).
    pub(crate) fn sign_in_here(&mut self, cx: &mut Context<Self>) {
        let platform = match &mut self.setup {
            Some(Setup::Configure(c)) => {
                c.asked_sign_in = true;
                c.error = None;
                c.platform
            }
            Some(Setup::Edit(e)) => {
                e.asked_sign_in = true;
                e.error = None;
                e.platform
            }
            _ => return,
        };
        let provider = crate::sign_in::provider(platform.id);
        self.sign_ins.update(cx, |s, cx| s.start(provider, cx));
        cx.notify();
    }

    /// A sign-in started, moved on or ended: the dialog follows it. Signed in from here, its
    /// key is the account's, and the chat field shows the account's channel.
    fn sign_ins_changed(&mut self, cx: &mut Context<Self>) {
        use lightair_model::AccountKey;
        let (platform, chat, just_in) = match &mut self.setup {
            Some(Setup::Configure(c)) => {
                let was = c.official_in;
                c.official_in =
                    crate::keys::offers_account_key(c.platform.id) && lightair_live::official::signed_in(c.platform.id);
                let just_in = c.official_in && !was && c.asked_sign_in;
                if just_in {
                    c.asked_sign_in = false;
                    if c.account_key == AccountKey::Pasted {
                        c.account_key = AccountKey::Account;
                    }
                    c.error = None;
                }
                (c.platform, c.chat.clone(), just_in)
            }
            Some(Setup::Edit(e)) => {
                let was = e.official_in;
                e.official_in = lightair_live::official::signed_in(e.platform.id);
                let just_in = e.official_in && !was && e.asked_sign_in;
                if just_in {
                    e.asked_sign_in = false;
                    if e.options.account_key == AccountKey::Pasted {
                        e.options.account_key = AccountKey::Account;
                    }
                    e.error = None;
                }
                (e.platform, e.chat.clone(), just_in)
            }
            _ => return cx.notify(),
        };
        if just_in && let Some(handle) = self.window {
            let hint = chat_hint(platform);
            let _ = handle.update(cx, |_, window, cx| chat.update(cx, |i, cx| i.set_placeholder(hint, window, cx)));
        }
        cx.notify();
    }

    /// Under "Stream key from" while the key is the account's: who's signed in, or signing in
    /// right here. One line in every state, so the dialog keeps its height.
    fn account_row(&self, p: &'static Platform, key: lightair_model::AccountKey, cx: &mut Context<Self>) -> Div {
        use crate::sign_in::Note;
        let provider = crate::sign_in::provider(p.id);
        let note = self.sign_ins.read(cx).note(provider).cloned();
        let who = crate::sign_in::account_name(p.id);
        let name = provider_name(p);
        let line = |c: Hsla| div().flex_1().min_w_0().text_size(px(12.)).text_color(c);
        let button = |id: &'static str, label: SharedString| {
            Button::new(id)
                .flex_none()
                .label(label)
                .xsmall()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.sign_in_here(cx)))
        };
        let row = div()
            .w_full()
            .min_h(px(36.))
            .flex()
            .items_center()
            .gap_2()
            .py_1p5()
            .pl_2p5()
            .pr_1p5()
            .rounded(px(8.))
            .bg(tok::bg_app());
        match (who, note) {
            (_, Some(Note::Waiting(m))) => {
                let text = match crate::sign_in::code_in(&m) {
                    Some(code) => line(tok::text_secondary())
                        .flex()
                        .flex_wrap()
                        .gap_x_1()
                        .child(format!("Check {name} shows"))
                        .child(div().font_family(ui::MONO).text_color(tok::text()).child(format!("{code},")))
                        .child("then Authorize"),
                    None => line(tok::text_secondary()).child(m),
                };
                row.child(ui::icon("app-window").flex_none().size(px(14.)).text_color(tok::text_secondary()))
                    .child(text)
            }
            (Some(who), _) => row
                .child(div().flex_none().size(px(6.)).rounded_full().bg(tok::ok()))
                .child(
                    line(tok::text())
                        .flex()
                        .gap_1()
                        .child(div().flex_none().child("Signed in as"))
                        .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(who)),
                )
                .child(div().flex_none().pr_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(
                    if key == lightair_model::AccountKey::NewBroadcast {
                        "Broadcast made at go-live"
                    } else {
                        "Key fetched at go-live"
                    },
                )),
            (None, Some(Note::Failed(e))) => row
                .child(ui::icon("circle-alert").flex_none().size(px(14.)).text_color(tok::error()))
                .child(line(tok::text()).child(crate::sign_in::reason(&e)))
                .child(button("account-retry", "Try again".into())),
            (None, None) => row
                .child(line(tok::text_secondary()).child("Not signed in"))
                .child(button("account-sign-in", format!("Sign in with {name}").into())),
        }
    }

    /// Asks for a vertical canvas, to send once it's there.
    pub fn request_vertical(&mut self, cx: &mut Context<Self>) {
        if let Some(Setup::Configure(c)) = &mut self.setup {
            c.want_vertical = true;
        }
        cx.emit(AddVerticalCanvas);
    }

    /// Types into the picker's search (screenshot hooks).
    pub fn type_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Setup::Pick(p)) = &self.setup {
            let text = text.to_string();
            p.search.update(cx, |s, cx| s.set_value(text, window, cx));
            cx.notify();
        }
    }

    pub fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search platforms: Twitch, 치지직, ニコニコ, 哔哩哔哩…"));
        let changes = cx.subscribe_in(&search, window, |this, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => cx.notify(),
            // Return: the first platform found
            InputEvent::PressEnter { .. } => {
                let query = state.read(cx).value().to_string();
                if !query.trim().is_empty()
                    && let Some(p) = PLATFORMS.iter().find(|p| p.id != "custom" && platforms::matches(p, &query))
                {
                    this.choose(p, window, cx);
                }
            }
            _ => {}
        });
        search.update(cx, |s, cx| s.focus(window, cx));
        self.setup = Some(Setup::Pick(Pick { search, _changes: changes }));
        cx.notify();
    }

    pub fn choose(&mut self, platform: &'static Platform, window: &mut Window, cx: &mut Context<Self>) {
        let server_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if platform.id == "custom" {
                "rtmp://…, srt://… or https://… (WHIP)"
            } else {
                "Paste the server URL"
            })
        });
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if platform.id == "custom" { "Stream key, token or SRT stream ID" } else { "Stream key" })
                .masked(true)
        });
        // signed in officially: the account's own channel, to change if it's another one
        let chat = chat_input(platform, platforms::own_chat_channel(platform.id).as_deref(), window, cx);
        // The shape it wants: a vertical canvas for vertical platforms, when there is one.
        let workspace = self.studio.read(cx).workspace().clone();
        let canvas = match platform.shape {
            Shape::Vertical => workspace.canvases.iter().find(|f| f.height > f.width).map(|f| f.id),
            Shape::Landscape => None,
        };
        let official_in = crate::keys::offers_account_key(platform.id) && lightair_live::official::signed_in(platform.id);
        // nothing to type when the account gives the key (and, on Kick, the server)
        let on_account = official_in || can_sign_in(platform.id);
        let first = if on_account && (crate::keys::account_names_server(platform.id) || !platform.servers.is_empty()) {
            None
        } else if platform.servers.is_empty() {
            Some(server_input.clone())
        } else {
            Some(key.clone())
        };
        if let Some(first) = first {
            first.update(cx, |i, cx| i.focus(window, cx));
        }
        self.setup = Some(Setup::Configure(Configure {
            platform,
            server: platforms::nearest_server(platform),
            server_input,
            key,
            chat,
            canvas,
            // where the platform signs in: its own key, nothing to paste (signing in, here)
            account_key: if official_in || can_sign_in(platform.id) {
                lightair_model::AccountKey::Account
            } else {
                lightair_model::AccountKey::Pasted
            },
            official_in,
            asked_sign_in: false,
            error: None,
            want_vertical: false,
        }));
        self.window = Some(window.window_handle());
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(Setup::Configure(c)) = &mut self.setup else { return };
        let from_account =
            c.account_key != lightair_model::AccountKey::Pasted && crate::keys::account_names_server(c.platform.id);
        let server = match c.platform.servers.get(c.server) {
            Some((_, url)) => url.to_string(),
            // the account gives the address when going live; Kick's own ingest until then
            None if from_account && c.platform.id == "kick" => crate::keys::KICK_INGEST.to_string(),
            None => c.server_input.read(cx).value().trim().to_string(),
        };
        let key = c.key.read(cx).value().trim().to_string();
        if platforms::is_auto(&server) {
            platforms::warm_twitch_auto();
        }
        let protocol = StreamProtocol::of(&server);
        // RTMP and WHIP need a key (stream key, bearer token); for SRT it's an optional stream ID.
        let needs_key = matches!(protocol, Some(StreamProtocol::Rtmp | StreamProtocol::Whip));
        c.error = if protocol.is_none() {
            Some(if server.is_empty() {
                "Paste the server URL.".into()
            } else {
                "That doesn't look like a server URL (rtmp://, rtmps://, srt:// or https://).".into()
            })
        } else if needs_key && key.is_empty() && c.account_key == lightair_model::AccountKey::Pasted {
            Some("Paste the stream key.".into())
        } else if c.account_key != lightair_model::AccountKey::Pasted && !c.official_in {
            Some(format!("Sign in to {}, or paste a key.", provider_name(c.platform)))
        } else {
            None
        };
        if c.error.is_some() {
            cx.notify();
            return;
        }
        let workspace = self.studio.read(cx).workspace().clone();
        let base = if c.platform.id == "custom" { host_of(&server) } else { c.platform.name.to_string() };
        let taken = |n: &str| workspace.outputs.destinations.iter().any(|d| d.name == n);
        let name =
            if taken(&base) { (2..).map(|n| format!("{base} {n}")).find(|n| !taken(n)).unwrap_or(base) } else { base };
        let destination = Destination {
            id: Id::new(),
            name,
            server,
            enabled: true,
            canvas: c.canvas,
            platform: Some(c.platform.id.to_string()),
            encoding: None,
            audio_mix: None,
            vod_mix: None,
            chat: Some(c.chat.read(cx).value().trim().to_string()).filter(|c| !c.is_empty()),
            options: StreamOptions { account_key: c.account_key, ..Default::default() },
        };
        if c.account_key == lightair_model::AccountKey::Pasted
            && let Err(e) = crate::secrets::set_stream_key(destination.id, &key)
        {
            c.error = Some(format!("Couldn't save the stream key: {e}"));
            cx.notify();
            return;
        }
        let live = runtime().any_stream_running();
        let new_id = destination.id;
        self.studio.update(cx, |s, cx| {
            let _ = s.execute(Command::AddDestination { destination }, cx);
            // a destination added to a stream that's on air starts at once (it was just chosen)
            if live {
                s.start_destination(new_id, cx);
            }
        });
        self.setup = None;
        cx.notify();
    }

    /// Opens a destination's settings.
    /// Scrolls the destination dialog down by `px` (a check hook).
    pub fn scroll_dialog(&mut self, px_: f32, cx: &mut Context<Self>) {
        self.dialog_scroll.set_offset(point(px(0.), px(-px_)));
        cx.notify();
    }

    /// The open sheet's quality on its own with Advanced open, at `what` (`cqp`, `vbr`, `cbr` or
    /// nothing: the defaults) (a screenshot hook).
    pub fn check_advanced(&mut self, what: &str, cx: &mut Context<Self>) {
        if let Some(Setup::Edit(e)) = &mut self.setup {
            let enc = e.encoding.get_or_insert_with(Encoding::default);
            enc.advanced.rate_control = match what {
                "cqp" => Some(RateControl::Cqp { q: RateControl::DEFAULT_CQ }),
                "vbr" => Some(RateControl::Vbr { max_kbps: None }),
                _ => None,
            };
            e.advanced_open = true;
        }
        cx.notify();
    }

    /// Opens a destination's sheet with its Dual Format caps shown (a screenshot hook).
    pub fn open_edit_with_more(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        self.dual_more = true;
        self.open_edit(id, window, cx);
        // once laid out, at its end: the card and its caps in view
        let scroll = self.dialog_scroll.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
            scroll.scroll_to_bottom();
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub fn open_edit(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(d) = workspace.outputs.destinations.iter().find(|d| d.id == id).cloned() else { return };
        let platform = d
            .platform
            .as_deref()
            .and_then(platforms::by_id)
            .or_else(|| platforms::guess(&d.server))
            .unwrap_or(platforms::custom());
        let server = platform.servers.iter().position(|(_, url)| *url == d.server);
        let name = cx.new(|cx| InputState::new(window, cx));
        name.update(cx, |i, cx| i.set_value(d.name.clone(), window, cx));
        let server_input = cx.new(|cx| InputState::new(window, cx).placeholder("Server URL"));
        if server.is_none() {
            server_input.update(cx, |i, cx| i.set_value(d.server.clone(), window, cx));
        }
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if cfg!(windows) { "Saved in Windows Credential Manager · paste a new key to replace it" } else { "Saved in your Keychain · paste a new key to replace it" })
                .masked(true)
        });
        let chat = chat_input(platform, d.chat.as_deref(), window, cx);
        let backup_server = cx.new(|cx| InputState::new(window, cx).placeholder("rtmp://backup.example.com/live"));
        if let Some(b) = &d.options.backup {
            backup_server.update(cx, |i, cx| i.set_value(b.server.clone(), window, cx));
        }
        let backup_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Empty: the same key as the main stream")
                .masked(true)
        });
        let srt_pass = cx.new(|cx| InputState::new(window, cx).placeholder("10 to 79 characters").masked(true));
        if let Some(pass) = crate::secrets::srt_passphrase(id) {
            srt_pass.update(cx, |i, cx| i.set_value(pass, window, cx));
        }
        self.setup = Some(Setup::Edit(Box::new(Edit {
            id,
            platform,
            name,
            server,
            server_input,
            key,
            chat,
            canvas: d.canvas,
            encoding: d.encoding,
            audio_mix: d.audio_mix,
            vod_mix: d.vod_mix,
            options: d.options.clone(),
            official_in: lightair_live::official::signed_in(platform.id),
            asked_sign_in: false,
            error: None,
            asking_to_close: false,
            advanced_open: false,
            backup_server,
            backup_key,
            srt_pass,
        })));
        self.window = Some(window.window_handle());
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(Setup::Edit(e)) = &mut self.setup else { return };
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(old) = workspace.outputs.destinations.iter().find(|d| d.id == e.id).cloned() else { return };
        let destination = edited(e, &old, cx);
        if StreamProtocol::of(&destination.server).is_none() {
            e.asking_to_close = false;
            e.error = Some("That doesn't look like a server URL (rtmp://, rtmps://, srt:// or https://).".into());
            cx.notify();
            return;
        }
        if platforms::is_auto(&destination.server) {
            platforms::warm_twitch_auto();
        }
        if let Some(b) = &destination.options.backup
            && !matches!(StreamProtocol::of(&b.server), Some(StreamProtocol::Rtmp))
        {
            e.asking_to_close = false;
            e.error = Some("The backup stream needs an rtmp:// or rtmps:// server.".into());
            cx.notify();
            return;
        }
        let pass = e.srt_pass.read(cx).value().trim().to_string();
        if destination.options.srt_listen.is_some() && !pass.is_empty() && !(10..=79).contains(&pass.chars().count()) {
            e.asking_to_close = false;
            e.error = Some("The passphrase needs 10 to 79 characters.".into());
            cx.notify();
            return;
        }
        let backup_key = e.backup_key.read(cx).value().trim().to_string();
        if destination.options.backup.is_some() && !backup_key.is_empty() {
            let _ = crate::secrets::set_backup_key(e.id, &backup_key);
        }
        if destination.options.srt_listen.is_some() {
            let _ = crate::secrets::set_srt_passphrase(e.id, &pass);
        }
        let key = e.key.read(cx).value().trim().to_string();
        if !key.is_empty()
            && let Err(err) = crate::secrets::set_stream_key(e.id, &key)
        {
            e.error = Some(format!("Couldn't save the stream key: {err}"));
            e.asking_to_close = false;
            cx.notify();
            return;
        }
        // Adaptive bitrate is the shared encoder's: the destinations that shared one with this
        // one, and still would but for it, change with it (one undo step).
        let mut commands = Vec::new();
        if destination.options.adaptive_bitrate != old.options.adaptive_bitrate {
            let caps = self.studio.read(cx).engine().capabilities.encoders.clone();
            let mut was = destination.clone();
            was.options.adaptive_bitrate = old.options.adaptive_bitrate;
            for o in workspace.outputs.destinations.iter().filter(|o| o.id != old.id) {
                if crate::encoding::why_apart(&caps, &workspace, &old, o).is_none()
                    && crate::encoding::why_apart(&caps, &workspace, &was, o).is_none()
                {
                    let mut partner = o.clone();
                    partner.options.adaptive_bitrate = destination.options.adaptive_bitrate;
                    commands.push(Command::UpdateDestination { destination: partner });
                }
            }
        }
        let command = if commands.is_empty() {
            Command::UpdateDestination { destination }
        } else {
            commands.insert(0, Command::UpdateDestination { destination });
            Command::Batch { label: "Change adaptive bitrate".into(), commands }
        };
        self.studio.update(cx, |s, cx| {
            let _ = s.execute(command, cx);
        });
        self.setup = None;
        cx.notify();
    }

    /// Whether the destination being edited has changes not saved (a new key counts).
    fn edit_changed(&self, e: &Edit, cx: &App) -> bool {
        let workspace = self.studio.read(cx).workspace();
        let Some(old) = workspace.outputs.destinations.iter().find(|d| d.id == e.id) else { return false };
        // (an empty chat channel saved as Some("") is the same as none)
        let mut was = old.clone();
        was.chat = was.chat.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        edited(e, old, cx) != was
            || !e.key.read(cx).value().trim().is_empty()
            || !e.backup_key.read(cx).value().trim().is_empty()
            || (e.options.srt_listen.is_some()
                && e.srt_pass.read(cx).value().trim() != crate::secrets::srt_passphrase(e.id).unwrap_or_default())
    }

    /// Escape on the destination sheet (the window's Deselect, which Escape is bound to): closes
    /// it, or asks first; while asking, back to editing, never a silent discard.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        match &mut self.setup {
            Some(Setup::Edit(e)) if e.asking_to_close => {
                e.asking_to_close = false;
                cx.notify();
            }
            _ => self.close_dialog(cx),
        }
    }

    /// Closes the destination sheet (the scrim, Escape); an edit with changes not saved asks
    /// first, in its footer.
    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        let changed = match &self.setup {
            Some(Setup::Edit(e)) => self.edit_changed(e, cx),
            _ => false,
        };
        match &mut self.setup {
            Some(Setup::Edit(e)) if changed => e.asking_to_close = true,
            _ => self.setup = None,
        }
        cx.notify();
    }

    fn remove_destination(&mut self, id: Id, cx: &mut Context<Self>) {
        crate::secrets::delete_stream_key(id);
        self.studio.update(cx, |s, cx| {
            // a destination on air stops before it goes; the others carry on
            if runtime().get(OutputKey::Stream(id)).state.is_running() {
                s.stop_destination(id, cx);
            }
            let _ = s.execute(Command::RemoveDestination { destination: id }, cx);
        });
        self.setup = None;
        cx.notify();
    }

    /// Twitch's Dual Format (docs/plans/twitch-dual-format.md §4): the vertical canvas sent with
    /// the landscape one, for phones held upright, through Enhanced Broadcasting. Off by default.
    fn dual_format_card(&self, e: &Edit, workspace: &Workspace, cx: &mut Context<Self>) -> Option<Div> {
        if e.platform.id != "twitch" {
            return None;
        }
        let on = e.options.enhanced.as_ref().is_some_and(|x| x.vertical_canvas.is_some());
        let vertical = workspace.canvases.iter().find(|c| c.height > c.width).cloned();
        let main = e.canvas.and_then(|id| workspace.canvas(id)).unwrap_or(workspace.primary_canvas()).clone();
        let landscape = main.width >= main.height;
        let can = vertical.is_some() && landscape;
        let vertical_id = vertical.as_ref().map(|v| v.id);
        let switch = toggle("dual-format", on)
            .when(!can && !on, |d| d.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(Setup::Edit(e)) = &mut this.setup {
                    e.options.enhanced = match (on, vertical_id) {
                        (true, _) => None,
                        (false, Some(v)) if can => Some(lightair_model::EnhancedBroadcasting {
                            vertical_canvas: Some(v),
                            ..e.options.enhanced.clone().unwrap_or_default()
                        }),
                        _ => e.options.enhanced.clone(),
                    };
                }
                cx.notify();
            }));
        // the explanation behind the ⓘ (docs/ui-sweep.md: a control shows its label and value)
        let tip = {
            let pictures = match &vertical {
                Some(v) => format!(
                    "{} {}×{} goes to computers and TVs; {} {}×{} to phones held upright.",
                    main.name, main.width, main.height, v.name, v.width, v.height
                ),
                None => "The landscape canvas goes to computers and TVs; a vertical canvas to phones held upright.".into(),
            };
            format!(
                "One Twitch broadcast with both pictures. {pictures} It needs about 12.5 Mbps of upload at 1080p (14 at 1440p); without Twitch's server-side transcode, which Partners and some Affiliates get, about 13.5 Mbps. Going live asks Twitch for the best settings for this {}, using its chip, memory and canvases.",
                crate::ui::MACHINE
            )
        };
        let mut card = form_card("Dual Format").child(form_row("Dual Format", Some(tip.into()), switch));
        if vertical.is_none() {
            card = card.child(canvas_note(
                "smartphone",
                "Dual Format needs a vertical canvas.".into(),
                Some(
                    Button::new("dual-add-vertical")
                        .label("Add vertical canvas")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(AddVerticalCanvas))),
                ),
            ));
        }
        if on && vertical.is_some() {
            // state to act on, one short line: the last Go live went landscape only, or Twitch cautioned
            if let Some(note) = crate::enhanced::summary(e.id).and_then(|s| s.note) {
                let short = if note.starts_with("Sent landscape only") { "Last Go live: landscape only" } else { "Last Go live: Twitch's note" };
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(tok::warn())
                        .child(short)
                        .child(ui::info("dual-note", note)),
                );
            }
            // the caps Twitch's plan keeps within, behind More (Auto: Twitch decides)
            let more = self.dual_more;
            card = card.child(
                div()
                    .id("dual-more")
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .hover(|d| d.text_color(tok::text()))
                    .child(ui::icon(if more { "chevron-down" } else { "chevron-right" }).size(px(12.)))
                    .child("More")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dual_more = !this.dual_more;
                        cx.notify();
                    })),
            );
            if more {
                let caps = e.options.enhanced.clone().unwrap_or_default();
                let set = |f: fn(&mut lightair_model::EnhancedBroadcasting, Option<u32>), value: Option<u32>| {
                    cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup
                            && let Some(x) = &mut e.options.enhanced
                        {
                            f(x, value);
                        }
                        cx.notify();
                    })
                };
                let mut upload = segments();
                for (i, (label, kbps)) in
                    [("Auto", None), ("6 Mbps", Some(6000)), ("8 Mbps", Some(8000)), ("10 Mbps", Some(10_000)), ("12.5 Mbps", Some(12_500))]
                        .into_iter()
                        .enumerate()
                {
                    upload = upload.child(
                        segment(("dual-upload", i), label, caps.max_bitrate_kbps == kbps, true)
                            .on_click(set(|x, v| x.max_bitrate_kbps = v, kbps)),
                    );
                }
                let mut tracks = segments();
                for (i, (label, n)) in [("Auto", None), ("2", Some(2)), ("3", Some(3)), ("4", Some(4)), ("5", Some(5))].into_iter().enumerate() {
                    tracks = tracks.child(
                        segment(("dual-tracks", i), label, caps.max_video_tracks == n, true)
                            .on_click(set(|x, v| x.max_video_tracks = v, n)),
                    );
                }
                card = card
                    .child(form_row(
                        "Most upload",
                        Some("The most upload Twitch's plan may use. Auto: Twitch decides from this computer and the canvases.".into()),
                        upload,
                    ))
                    .child(form_row(
                        "Most video tracks",
                        Some("The most encodes this computer runs for the stream. Fewer is lighter; Twitch makes the rest where it can.".into()),
                        tracks,
                    ));
            }
        }
        Some(card)
    }

    fn edit_view(&self, e: &Edit, workspace: &Workspace, cx: &mut Context<Self>) -> Div {
        let p = e.platform;
        let caps = self.studio.read(cx).engine().capabilities.encoders.clone();
        let row = |name: &'static str, tip: Option<&'static str>, control: AnyElement| form_row(name, tip.map(SharedString::from), control);
        let card = form_card;
        let seg = segments;
        let me = cx.entity().downgrade();
        // Change the dialog's draft encoding.
        let set = move |f: Box<dyn Fn(&mut Encoding)>| {
            let me = me.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                if let Some(me) = me.upgrade() {
                    me.update(cx, |this, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup
                            && let Some(enc) = &mut e.encoding
                        {
                            f(enc);
                        }
                        cx.notify();
                    });
                }
            }
        };
        let chip = |id: (&'static str, usize), text: String, on: bool, enabled: bool| segment(id, text, on, enabled);

        // Server: the platform's list, or the typed address.
        let server = if p.servers.len() > 1 {
            let current = e.server.and_then(|i| p.servers.get(i)).map_or("Custom address", |(l, _)| *l);
            let selected = e.server;
            let me = cx.entity().downgrade();
            row("Server", None, div().flex_1().min_w_0().child(Button::new("edit-server").label(current).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    for (i, (l, _)) in p.servers.iter().enumerate() {
                        let me = me.clone();
                        menu =
                            menu.item(PopupMenuItem::new(*l).checked(selected == Some(i)).on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| {
                                        if let Some(Setup::Edit(e)) = &mut this.setup {
                                            e.server = Some(i);
                                        }
                                        cx.notify();
                                    });
                                }
                            }));
                    }
                    menu.max_h(px(320.)).scrollable(true)
                },
            )).into_any_element())
        } else if p.servers.len() == 1 && e.server.is_some() {
            row("Server", None, div().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_tertiary()).child(host_of(p.servers[0].1)).into_any_element())
        } else {
            row("Server URL", None, div().flex_1().min_w_0().child(Input::new(&e.server_input).small()).into_any_element())
        };

        // Shape.
        let mut shapes = seg();
        for (i, f) in workspace.canvases.iter().enumerate() {
            let id = (f.id != workspace.primary_canvas().id).then_some(f.id);
            shapes = shapes.child(
                chip(("edit-shape", i), format!("{} {}", f.name, aspect_label(f)), e.canvas == id, true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup {
                            e.canvas = id;
                        }
                        cx.notify();
                    }),
                ),
            );
        }

        // Sound: the master or a mix; Twitch also takes a VOD track (a second mix kept in VODs).
        // (the audio engine plays the first five mixes out: the rest can't be picked)
        let mixes: Vec<(Id, String, bool)> = workspace
            .audio
            .mixes
            .iter()
            .enumerate()
            .map(|(k, m)| (m.id, m.name.clone(), k < 5))
            .collect();
        // a mix by id: its name (the master / off when none)
        let mix_name = |id: Option<Id>, none: &str| {
            id.and_then(|id| mixes.iter().find(|m| m.0 == id)).map_or(none.to_string(), |m| m.1.clone())
        };
        let me = cx.entity().downgrade();
        // a dropdown that sets e.audio_mix or e.vod_mix (`vod`)
        let mix_menu = |id: &'static str, current: String, none: &'static str, vod: bool| {
            let (me, mixes) = (me.clone(), mixes.clone());
            Button::new(id).label(current).small().outline().w_full().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                let pick = |mix: Option<Id>| {
                    let me = me.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                if let Some(Setup::Edit(e)) = &mut this.setup {
                                    if vod {
                                        e.vod_mix = mix;
                                    } else {
                                        e.audio_mix = mix;
                                    }
                                }
                                cx.notify();
                            });
                        }
                    }
                };
                menu = menu.item(PopupMenuItem::new(none).on_click(pick(None)));
                if !mixes.is_empty() {
                    menu = menu.separator().item(PopupMenuItem::label("Mixes"));
                }
                for (mid, name, usable) in mixes.iter().cloned() {
                    menu = menu.item(PopupMenuItem::new(name).disabled(!usable).on_click(pick(Some(mid))));
                }
                menu
            })
        };
        let audio_row = mix_menu("edit-audio-mix", mix_name(e.audio_mix, "Master"), "Master", false);
        // (the editor's platform: the saved one, or the one its server address belongs to)
        let twitch = p.id == "twitch";
        let vod_row = twitch.then(|| mix_menu("edit-vod-mix", mix_name(e.vod_mix, "Off"), "Off", true));

        // Quality: Automatic, or its own.
        let destination = workspace.outputs.destinations.iter().find(|d| d.id == e.id).cloned();
        let auto = destination.as_ref().map(|d| crate::encoding::automatic(workspace, d)).unwrap_or_default();
        let automatic = e.encoding.is_none();
        // "H.264 · 6 Mbps · canvas size": the quality it streams at, Automatic or its own
        let short = |enc: &Encoding| {
            format!(
                "{} · {} Mbps · {}",
                enc.encoder.label(),
                mbps(enc.bitrate_kbps),
                enc.height.map_or("canvas size".to_string(), |h| format!("{h}p"))
            )
        };
        let auto_tip = format!(
            "{}, keyframes every {} s, audio {} kbps: the shared bitrate, capped at what {} takes. Turn it off to choose its own.",
            short(&auto),
            auto.keyframe_s,
            auto.audio_kbps,
            p.name
        );
        let streams_at = short(&e.encoding.unwrap_or(auto));
        let mut quality = card("Quality").child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(13.))
                                .child("Automatic")
                                .child(ui::info("edit-auto-info", auto_tip)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(tok::text_tertiary())
                                .child(streams_at),
                        ),
                )
                .child(toggle("edit-auto", automatic).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Setup::Edit(e)) = &mut this.setup {
                        e.encoding = if e.encoding.is_some() { None } else { Some(auto) };
                    }
                    cx.notify();
                }))),
        );
        let shown_own = e.encoding.is_some();
        if let Some(enc) = e.encoding {
            LAST_ENCODING.with(|l| l.set(Some(enc)));
        }
        if let Some(enc) = e.encoding.or_else(|| LAST_ENCODING.with(|l| l.get())) {
            let mut encoders = seg();
            let wanted_address = match e.server.and_then(|i| e.platform.servers.get(i)) {
                Some((_, url)) => url.to_string(),
                None => e.server_input.read(cx).value().to_string(),
            };
            let av1_over = matches!(StreamProtocol::of(&wanted_address), Some(StreamProtocol::Rtmp) | None);
            let av1_ok = platforms::takes_av1(p) && av1_over;
            for (i, choice) in
                [VideoEncoder::H264, VideoEncoder::Hevc, VideoEncoder::Av1, VideoEncoder::Software].into_iter().enumerate()
            {
                let ok = crate::encoding::available(&caps, choice) && (choice != VideoEncoder::Av1 || av1_ok);
                let mut c = chip(("edit-encoder", i), choice.label().to_string(), enc.encoder == choice, ok);
                if choice == VideoEncoder::Av1 && !ok && crate::encoding::available(&caps, choice) {
                    c = c.line_through();
                }
                if ok {
                    c = c.on_click(set(Box::new(move |e| e.encoder = choice)));
                }
                encoders = encoders.child(c);
            }
            let max = p.max_kbps;
            let bitrate = div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("edit-bitrate-down")
                        .icon(ui::icon("minus"))
                        .xsmall()
                        .ghost()
                        .on_click(set(Box::new(|e| e.bitrate_kbps = e.bitrate_kbps.saturating_sub(500).max(500)))),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(84.))
                        .text_center()
                        .text_size(px(12.))
                        .font_family(crate::ui::MONO)
                        .child(format!("{:.1} Mbps", enc.bitrate_kbps as f32 / 1000.0)),
                )
                .child(
                    Button::new("edit-bitrate-up")
                        .icon(ui::icon("plus"))
                        .xsmall()
                        .ghost()
                        .on_click(set(Box::new(|e| e.bitrate_kbps = (e.bitrate_kbps + 500).min(51_000)))),
                )
                .when_some(max.filter(|m| enc.bitrate_kbps > *m), |d, m| {
                    d.child(div().flex_1().min_w_0().text_size(px(11.)).text_color(tok::warn()).child(format!(
                        "{} takes up to {} Mbps",
                        p.name,
                        m / 1000
                    )))
                });
            // frame rates the canvas allows: its own, and every second, third or fourth frame
            let canvas_fps =
                e.canvas.and_then(|f| workspace.canvas(f)).unwrap_or(workspace.primary_canvas()).fps();
            let mut rates = seg();
            for (i, (div, rate)) in Encoding::frame_rates(canvas_fps).into_iter().enumerate() {
                let text = if (rate - rate.round()).abs() < 0.05 { format!("{} fps", rate.round()) } else { format!("{rate:.1} fps") };
                rates = rates.child(
                    chip(("edit-fps", i), text, crate::encoding::fps_divisor_label(enc.fps_divisor, canvas_fps) == div, true)
                        .on_click(set(Box::new(move |e| e.fps_divisor = div))),
                );
            }
            let mut heights = seg();
            for (i, h) in [None, Some(1080), Some(720), Some(480), Some(360)].into_iter().enumerate() {
                heights = heights.child(
                    chip(
                        ("edit-height", i),
                        h.map_or("Canvas".to_string(), |h| format!("{h}p")),
                        enc.height == h,
                        true,
                    )
                    .on_click(set(Box::new(move |e| e.height = h))),
                );
            }
            let mut keys = seg();
            for (i, k) in [1, 2, 4].into_iter().enumerate() {
                keys = keys.child(
                    chip(("edit-keyframe", i), format!("{k} s"), enc.keyframe_s == k, true)
                        .on_click(set(Box::new(move |e| e.keyframe_s = k))),
                );
            }
            let mut audio = seg();
            for (i, k) in [96, 128, 160, 320].into_iter().enumerate() {
                audio = audio.child(
                    chip(("edit-audio", i), format!("{k} kbps"), enc.audio_kbps == k, true)
                        .on_click(set(Box::new(move |e| e.audio_kbps = k))),
                );
            }
            let hevc = enc.encoder == VideoEncoder::Hevc;
            let encoder_tip: &'static str = if av1_ok {
                "H.264 plays everywhere; HEVC streams to YouTube (most other platforms need H.264). AV1 is about a third smaller than H.264 at the same quality. It travels over enhanced RTMP, which YouTube and some servers take, and Lightair uses it for this destination only. Uses the graphics card's AV1 encoder where there is one, otherwise the CPU. Software encodes H.264 on the processor, for a computer without a hardware encoder."
            } else if p.id == "twitch" {
                "H.264 plays everywhere; HEVC streams to YouTube (most other platforms need H.264). Twitch doesn't take AV1. Custom servers that speak enhanced RTMP do. Software encodes H.264 on the processor, for a computer without a hardware encoder."
            } else {
                "H.264 plays everywhere; HEVC streams to YouTube (most other platforms need H.264). This destination doesn't take AV1: it needs an rtmp:// or rtmps:// server that speaks enhanced RTMP, like YouTube or a custom server. Software encodes H.264 on the processor, for a computer without a hardware encoder."
            };
            let advanced = self.advanced_section(e, enc, cx);
            let cqp = matches!(enc.advanced.rate_control, Some(RateControl::Cqp { .. }));
            quality = quality.child(ui::motion::reveal("out-quality", 10., shown_own, move || {
                div().flex().flex_col().gap_2p5()
                .child(div().h(px(1.)).bg(tok::border()))
                .child(row(
                    "Encoder",
                    Some(encoder_tip),
                    div().flex().items_center().gap_2().child(encoders).when(hevc, |d| {
                        d.child(div().text_size(px(11.)).text_color(tok::warn()).child("YouTube only"))
                    }).into_any_element(),
                ))
                // nothing to set under constant quality: Rate control's ⓘ says why
                .child(ui::motion::reveal("out-bitrate", 10., !cqp, move || {
                    row("Bitrate", None, bitrate.into_any_element())
                }))
                .child(row("Resolution", None, heights.into_any_element()))
                .child(row(
                    "Frame rate",
                    Some("Sends every frame of the canvas, or every second, third or fourth: 60 fps becomes 30. A lower rate is lighter on the encoder and the connection; a destination at its own rate has an encoder of its own."),
                    rates.into_any_element(),
                ))
                .child(row("Keyframes", Some("How often a full picture is sent: 2 s is what most platforms ask for."), keys.into_any_element()))
                .child(row("Audio bitrate", None, audio.into_any_element()))
                .child(advanced)
            }));
        }
        // Adaptive bitrate: RTMP/RTMPS only (the other protocols manage congestion themselves).
        let address = match e.server.and_then(|i| e.platform.servers.get(i)) {
            Some((_, url)) => url.to_string(),
            None => e.server_input.read(cx).value().to_string(),
        };
        let rtmp = matches!(StreamProtocol::of(&address), Some(StreamProtocol::Rtmp) | None);
        let mut shared_with = String::new();
        // Encoder sharing: who this destination shares with, as drafted here, and the others to
        // take settings from (each with what keeps it apart).
        if let Some(saved) = &destination {
            let others: Vec<Destination> =
                workspace.outputs.destinations.iter().filter(|o| o.id != e.id).cloned().collect();
            if !others.is_empty() {
                let mut draft = saved.clone();
                draft.server = address.clone();
                draft.canvas = e.canvas;
                draft.encoding = e.encoding;
                draft.audio_mix = e.audio_mix;
                draft.options = e.options.clone();
                // (a destination sharing its encoder as saved takes a changed adaptive bitrate
                // with it on saving, so it still shares)
                // (and whether taking its settings would share: not when what keeps them apart is
                // the platform's own, as a platform that takes no B-frames)
                let apart: Vec<(Destination, Option<&'static str>, bool)> = others
                    .iter()
                    .map(|o| {
                        let mut o2 = o.clone();
                        if crate::encoding::why_apart(&caps, workspace, saved, o).is_none() {
                            o2.options.adaptive_bitrate = draft.options.adaptive_bitrate;
                        }
                        let matched = crate::encoding::matched_to(workspace, &draft, o);
                        let can = crate::encoding::why_apart(&caps, workspace, &matched, o).is_none();
                        (o.clone(), crate::encoding::why_apart(&caps, workspace, &draft, &o2), can)
                    })
                    .collect();
                let sharing: Vec<&str> =
                    apart.iter().filter(|(_, why, _)| why.is_none()).map(|(o, _, _)| o.name.as_str()).collect();
                let shared = !sharing.is_empty();
                shared_with = sharing.join(", ");
                let label = if shared { shared_with.clone() } else { "No one".to_string() };
                let me = cx.entity().downgrade();
                let ws = workspace.clone();
                let match_menu = Button::new("edit-match")
                    .small()
                    .outline()
                    .dropdown_caret(true)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .max_w(px(200.))
                            .when(shared, |d| d.child(div().flex_none().size(px(6.)).rounded_full().bg(tok::ok())))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if shared { tok::text() } else { tok::text_secondary() })
                                    .child(label),
                            ),
                    )
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu.label("Take settings from");
                        for (src, why, can) in apart.iter().cloned() {
                            let (me, ws, draft_base) = (me.clone(), ws.clone(), draft.clone());
                            let name: SharedString = src.name.clone().into();
                            menu = menu.item(
                                PopupMenuItem::element(move |_, _| {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_6()
                                        .child(div().min_w_0().truncate().child(name.clone()))
                                        .children(why.map(|w| {
                                            div()
                                                .flex_none()
                                                .text_size(px(11.))
                                                .text_color(tok::text_tertiary())
                                                .child(w)
                                        }))
                                })
                                .checked(why.is_none())
                                .disabled(!can)
                                .on_click(
                                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                        if let Some(me) = me.upgrade() {
                                            let moved = crate::encoding::matched_to(&ws, &draft_base, &src);
                                            me.update(cx, |this, cx| {
                                                if let Some(Setup::Edit(e)) = &mut this.setup {
                                                    e.canvas = moved.canvas;
                                                    e.encoding = moved.encoding;
                                                    e.audio_mix = moved.audio_mix;
                                                    e.options.adaptive_bitrate = moved.options.adaptive_bitrate;
                                                }
                                                cx.notify();
                                            });
                                        }
                                    },
                                ),
                            );
                        }
                        menu
                    });
                quality = quality.child(div().h(px(1.)).bg(tok::border())).child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(13.))
                                .child("Shares encoder with")
                                .child(ui::info("edit-match-info", SHARING_TIP)),
                        )
                        .child(div().flex_none().child(match_menu)),
                );
            }
        }
        // Adaptive bitrate, after who shares the encoder: it's the shared encoder's.
        let adaptive_tip = if !rtmp {
            "RTMP and RTMPS only: this protocol manages congestion itself.".to_string()
        } else if !shared_with.is_empty() {
            format!(
                "For the encoder it shares with {shared_with}. On: its bitrate follows the slowest connection. Off: it stays fixed, and a slow connection drops frames instead."
            )
        } else {
            ADAPTIVE_TIP.to_string()
        };
        let adaptive = e.options.adaptive_bitrate;
        quality = quality.child(div().h(px(1.)).bg(tok::border())).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(13.))
                        .child("Adaptive bitrate")
                        .child(ui::info("edit-adaptive-info", adaptive_tip)),
                )
                .child(toggle("edit-adaptive", adaptive && rtmp).on_click(cx.listener(move |this, _, _, cx| {
                    if rtmp && let Some(Setup::Edit(e)) = &mut this.setup {
                        e.options.adaptive_bitrate = !e.options.adaptive_bitrate;
                    }
                    cx.notify();
                }))),
        );
        // the colour it streams in: its canvas's, as streams carry it (nothing to set here)
        let canvas_id = e.canvas.unwrap_or(workspace.primary_canvas().id);
        let colour = lightair_host::own_outputs::colour_summary(
            workspace,
            canvas_id,
            lightair_host::own_outputs::Carry::Stream,
            false,
        );
        quality = quality.child(div().h(px(1.)).bg(tok::border())).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(13.))
                        .child("Colour")
                        .child(ui::info(
                            "edit-colour-info",
                            "Follows the canvas (Settings › Canvases). Streams and the virtual camera are \
                             always BT.709 and limited range, so a wider canvas is converted on the way out.",
                        )),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(div().flex_none().size(px(6.)).rounded_full().bg(tok::ok()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .font_family(crate::ui::MONO)
                                .text_color(tok::text_secondary())
                                .child(colour),
                        ),
                ),
        );
        // When the connection drops: the shared tries and delay (Settings › Streaming), or its own.
        let shared_rc = workspace.outputs.reconnect;
        let own_rc = e.options.reconnect;
        let set_rc = {
            let me = cx.entity().downgrade();
            move |f: Box<dyn Fn(Option<lightair_model::Reconnect>) -> Option<lightair_model::Reconnect>>| {
                let me = me.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| {
                            if let Some(Setup::Edit(e)) = &mut this.setup {
                                e.options.reconnect = f(e.options.reconnect);
                            }
                            cx.notify();
                        });
                    }
                }
            }
        };
        let mut reconnect = card("If the connection drops").child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(13.)).child("Same as the other destinations")).child(
                    div().text_size(px(11.)).text_color(tok::text_tertiary()).child(if own_rc.is_none() {
                        if shared_rc.retries == 0 {
                            "Don't reconnect.".to_string()
                        } else {
                            format!("{} tries, {} s apart, the wait growing a little each time.", shared_rc.retries, shared_rc.delay_s)
                        }
                    } else {
                        "Off: this destination uses its own tries below.".to_string()
                    }),
                ))
                .child(toggle("edit-rc-shared", own_rc.is_none()).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Setup::Edit(e)) = &mut this.setup {
                        e.options.reconnect = if e.options.reconnect.is_some() { None } else { Some(shared_rc) };
                    }
                    cx.notify();
                }))),
        );
        if let Some(rc) = own_rc {
            let mut tries = seg();
            for (i, (n, label)) in [(0u32, "Off"), (5, "5 tries"), (20, "20 tries"), (100, "Keep trying")].into_iter().enumerate() {
                tries = tries.child(
                    chip(("edit-rc-tries", i), label.to_string(), rc.retries == n, true)
                        .on_click(set_rc(Box::new(move |r| r.map(|r| lightair_model::Reconnect { retries: n, ..r })))),
                );
            }
            let mut delays = seg();
            for (i, d) in [2u32, 5, 10].into_iter().enumerate() {
                delays = delays.child(
                    chip(("edit-rc-delay", i), format!("{d} s"), rc.delay_s == d, rc.retries > 0)
                        .on_click(set_rc(Box::new(move |r| r.map(|r| lightair_model::Reconnect { delay_s: d, ..r })))),
                );
            }
            reconnect = reconnect
                .child(div().h(px(1.)).bg(tok::border()))
                .child(row("Reconnect", Some("How many times to try again when the server drops the connection. The row counts down to each try and can cancel or try now."), tries.into_any_element()))
                .child(row("Between tries", None, delays.into_any_element()));
        }
        // Which way out, and a delay.
        let set_opts = {
            let me = cx.entity().downgrade();
            move |f: Box<dyn Fn(&mut StreamOptions)>| {
                let me = me.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| {
                            if let Some(Setup::Edit(e)) = &mut this.setup {
                                f(&mut e.options);
                            }
                            cx.notify();
                        });
                    }
                }
            }
        };
        let network = {
            // (RTMP and RTMPS can choose; the others say so)
            let note = (!rtmp).then_some("Choosing a connection or address type works for RTMP and RTMPS only.");
            let current = e.options.network.interface.clone();
            let connected = lightair_platform::net::interfaces();
            let mut names: Vec<String> = Vec::new();
            for i in &connected {
                if !names.contains(&i.name) {
                    names.push(i.name.clone());
                }
            }
            let label = match &current {
                None => "Automatic".to_string(),
                Some(n) if names.contains(n) => lightair_platform::net::interface_label(n),
                Some(n) => format!("{} (not connected)", lightair_platform::net::interface_label(n)),
            };
            let menu_opts = set_opts.clone();
            let conn_menu = Button::new("edit-interface").label(label).small().outline().w_full().dropdown_caret(true).disabled(!rtmp).dropdown_menu({
                let names = names.clone();
                let current = current.clone();
                move |mut menu, _, _| {
                    menu = menu.item(PopupMenuItem::new("Automatic (the system's choice)").on_click(menu_opts(Box::new(|o| o.network.interface = None))));
                    // the saved one stays listed when its cable is out, so it can be seen and changed
                    let mut all = names.clone();
                    if let Some(c) = &current
                        && !all.contains(c)
                    {
                        all.push(c.clone());
                    }
                    for n in all {
                        let pick = n.clone();
                        menu = menu.item(
                            PopupMenuItem::new(lightair_platform::net::interface_label(&n))
                                .on_click(menu_opts(Box::new(move |o| o.network.interface = Some(pick.clone())))),
                        );
                    }
                    menu
                }
            });
            let mut families = seg();
            for (i, (fam, text)) in [
                (lightair_model::IpFamily::Auto, "Either"),
                (lightair_model::IpFamily::V4, "IPv4"),
                (lightair_model::IpFamily::V6, "IPv6"),
            ]
            .into_iter()
            .enumerate()
            {
                families = families.child(
                    chip(("edit-ipfamily", i), text.to_string(), e.options.network.ip_family == fam, rtmp)
                        .on_click(set_opts(Box::new(move |o| o.network.ip_family = fam))),
                );
            }
            // how its server is looked up: the app's way (Settings › Streaming), or its own
            let dns_now = e.options.network.dns.clone();
            let app_dns = lightair_live::dns::default();
            let dns_label = match &dns_now {
                lightair_model::Dns::Auto => format!("As in Settings ({})", app_dns.label()),
                other => other.label().to_string(),
            };
            let dns_opts = set_opts.clone();
            let dns_menu = Button::new("edit-dns").label(dns_label).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    use lightair_model::Dns;
                    let choices = [
                        (Dns::Auto, format!("As in Settings ({})", app_dns.label())),
                        (Dns::System, "System".to_string()),
                        (Dns::Cloudflare, "Cloudflare".to_string()),
                        (Dns::Google, "Google".to_string()),
                        (Dns::Quad9, "Quad9".to_string()),
                        (Dns::Mullvad, "Mullvad".to_string()),
                    ];
                    for (pick, label) in choices {
                        let on = pick == dns_now;
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(on)
                                .on_click(dns_opts(Box::new(move |o| o.network.dns = pick.clone()))),
                        );
                    }
                    menu
                },
            );
            card("Network")
                .child(row(
                    "Connection",
                    Some("Send over one connection, such as the Ethernet cable, whatever else is on. It's found again by name each time you go live."),
                    div().flex_1().min_w_0().child(conn_menu).into_any_element(),
                ))
                .child(row("Address type", None, families.into_any_element()))
                .child(row(
                    "DNS",
                    Some("How this destination finds its server. Encrypted DNS gets past a network that blocks or changes a platform's address."),
                    div().flex_1().min_w_0().child(dns_menu).into_any_element(),
                ))
                .when_some(note, |d, n| d.child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(n)))
        };
        let delay = {
            let current = e.options.delay;
            let mbps = match e.encoding {
                Some(enc) => enc.bitrate_kbps,
                None => destination.as_ref().map(|d| crate::encoding::automatic(workspace, d).bitrate_kbps).unwrap_or(6000),
            };
            let mut card_ = card("Delay").child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(13.)).child("Hold the stream back")).child(
                        div().text_size(px(11.)).text_color(tok::text_tertiary()).child(match current {
                            None => "Off: viewers see it as it happens.".to_string(),
                            Some(d) => format!(
                                "Viewers see it {} s late. It uses about {} MB of memory while live.",
                                d.seconds,
                                (mbps as u64 * d.seconds as u64 / 8000).max(1)
                            ),
                        }),
                    ))
                    .child(toggle("edit-delay", current.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup {
                            e.options.delay = match e.options.delay {
                                Some(_) => None,
                                None => Some(lightair_model::StreamDelay { seconds: 30, preserve_cutoff: false }),
                            };
                        }
                        cx.notify();
                    }))),
            );
            let shown_delay = current.is_some();
            if let Some(d) = current {
                LAST_DELAY.with(|l| l.set(Some(d)));
            }
            if let Some(d) = current.or_else(|| LAST_DELAY.with(|l| l.get())) {
                let mut secs = seg();
                for (i, n) in [10u32, 30, 60, 120].into_iter().enumerate() {
                    secs = secs.child(
                        chip(("edit-delay-s", i), format!("{n} s"), d.seconds == n, true)
                            .on_click(set_opts(Box::new(move |o| {
                                if let Some(x) = &mut o.delay {
                                    x.seconds = n
                                }
                            }))),
                    );
                }
                let preserve = toggle("edit-delay-preserve", d.preserve_cutoff).on_click(set_opts(Box::new(|o| {
                    if let Some(x) = &mut o.delay {
                        x.preserve_cutoff = !x.preserve_cutoff
                    }
                })));
                card_ = card_.child(ui::motion::reveal("out-delay", 10., shown_delay, move || {
                    div().flex().flex_col().gap_2p5()
                    .child(div().h(px(1.)).bg(tok::border()))
                    .child(row("Seconds", None, secs.into_any_element()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(13.)).child("Carry on after a drop")).child(
                                div().text_size(px(11.)).text_color(tok::text_tertiary()).child(
                                    "After a dropped connection, resume where it stopped instead of skipping ahead. Uses more memory while it reconnects.",
                                ),
                            ))
                            .child(preserve),
                    )
                }));
            }
            card_
        };
        // where the key comes from: pasted, the account's, or (YouTube) a new broadcast
        let mut key_source = seg();
        let youtube = e.platform.id.starts_with("youtube");
        let signs_in = can_sign_in(e.platform.id) || e.official_in;
        let mut sources = vec![
            (lightair_model::AccountKey::Pasted, "Pasted", true),
            (lightair_model::AccountKey::Account, "Your account", signs_in),
        ];
        if youtube {
            sources.push((lightair_model::AccountKey::NewBroadcast, "New broadcast", signs_in));
        }
        let on_account = e.options.account_key != lightair_model::AccountKey::Pasted;
        let account_row = (signs_in && crate::keys::offers_account_key(e.platform.id))
            .then(|| self.account_row(e.platform, e.options.account_key, cx));
        for (i, (source, label, usable)) in sources.into_iter().enumerate() {
            key_source = key_source.child(
                chip(("edit-key-source", i), label.to_string(), e.options.account_key == source, usable)
                    .on_click(set_opts(Box::new(move |o| o.account_key = source))),
            );
        }
        // Backup stream: a second server the stream switches to when the main one stops.
        let backup_card = (rtmp && e.options.srt_listen.is_none() && e.options.enhanced.is_none()).then(|| {
            let current = e.options.backup.clone();
            let status = runtime().get(OutputKey::Stream(e.id));
            let mut card_ = card("Backup").child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(13.))
                                    .child("Backup stream")
                                    .child(ui::info("edit-backup-info", "Lightair keeps a second connection to the backup ready and switches to it when the main stream has been down for this long, without ending the broadcast. YouTube takes the same stream key on its backup address.")),
                            )
                            .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(
                                match &current {
                                    None => "Switches over if the main one stops".to_string(),
                                    Some(b) => format!("Switches after {} s", b.after_s),
                                },
                            )),
                    )
                    .child(toggle("edit-backup", current.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup {
                            e.options.backup = match e.options.backup {
                                Some(_) => None,
                                None => Some(lightair_model::Backup::default()),
                            };
                        }
                        cx.notify();
                    }))),
            );
            let shown = current.is_some();
            if let Some(b) = &current {
                LAST_BACKUP.with(|l| l.set(Some((b.after_s, b.go_back))));
            }
            let (after_s, go_back) = current
                .as_ref()
                .map(|b| (b.after_s, b.go_back))
                .or_else(|| LAST_BACKUP.with(|l| l.get()))
                .unwrap_or((10, true));
            let mut after = seg();
            for (i, n) in [5u32, 10, 20].into_iter().enumerate() {
                after = after.child(chip(("edit-backup-after", i), format!("{n} s"), after_s == n, true).on_click(
                    set_opts(Box::new(move |o| {
                        if let Some(b) = &mut o.backup {
                            b.after_s = n
                        }
                    })),
                ));
            }
            let back = toggle("edit-backup-back", go_back).on_click(set_opts(Box::new(|o| {
                if let Some(b) = &mut o.backup {
                    b.go_back = !b.go_back
                }
            })));
            let line = match (status.state.is_running(), status.backup) {
                (true, lightair_host::outputs::BackupState::Ready) => Some(("Main healthy · backup ready", tok::live())),
                (true, lightair_host::outputs::BackupState::BackupFailed) => Some(("Backup can't connect", tok::warn())),
                (true, lightair_host::outputs::BackupState::OnBackup { .. }) => Some(("On the backup stream", tok::warn())),
                _ => None,
            };
            let server_in = e.backup_server.clone();
            let key_in = e.backup_key.clone();
            card_ = card_.child(ui::motion::reveal("out-backup", 10., shown, move || {
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(div().h(px(1.)).bg(tok::border()))
                    .child(form_row("Server", None, div().flex_1().min_w_0().child(Input::new(&server_in).small()).into_any_element()))
                    .child(form_row(
                        "Stream key",
                        None,
                        div().flex_1().min_w_0().child(Input::new(&key_in).small().mask_toggle()).into_any_element(),
                    ))
                    .child(form_row(
                        "Switch after",
                        Some("How long the main stream may be down before Lightair uses the backup.".into()),
                        after.into_any_element(),
                    ))
                    .child(form_row(
                        "Go back",
                        Some("When the main stream has been healthy for 30 seconds, Lightair goes back to it and keeps the backup ready again.".into()),
                        back.into_any_element(),
                    ))
                    .children(line.map(|(t, c)| div().text_size(px(12.)).text_color(c).child(t)))
            }));
            card_
        });
        let id = e.id;
        // An SRT address: Caller (Lightair connects out) or Listener (players connect in).
        let listen = e.options.srt_listen;
        let mode_row = (address.to_ascii_lowercase().starts_with("srt://") || listen.is_some()).then(|| {
            let mut m = seg();
            for (i, on) in [listen.is_none(), listen.is_some()].into_iter().enumerate() {
                m = m.child(chip(("edit-srt-mode", i), ["Caller", "Listener"][i].to_string(), on, true).on_click(
                    cx.listener(move |this, _, window, cx| {
                        if let Some(Setup::Edit(e)) = &mut this.setup {
                            if i == 1 {
                                e.options.srt_listen.get_or_insert_with(Default::default);
                                // a listener asks for a passphrase by default: a made one
                                if e.srt_pass.read(cx).value().trim().is_empty() {
                                    let pass = lightair_remote::new_password();
                                    e.srt_pass.update(cx, |s, cx| s.set_value(pass, window, cx));
                                }
                            } else {
                                e.options.srt_listen = None;
                            }
                        }
                        cx.notify();
                    }),
                ));
            }
            row(
                "Mode",
                Some("Caller: Lightair connects out to a server. Listener: Lightair waits and the player or server connects in, which suits a decoder or an app on your network."),
                m.into_any_element(),
            )
        });
        let (mode_for_listener, mode_for_caller) =
            if listen.is_some() { (mode_row, None) } else { (None, mode_row) };
        let mut connection_listener: Option<Div> = None;
        if let Some(l) = listen {
            let status = runtime().get(OutputKey::Stream(e.id));
            let running = status.state.is_running();
            let mut ports = div().min_w_0().flex().items_center().gap_1();
            ports = ports
                .child(Button::new("edit-port-down").icon(ui::icon("minus")).xsmall().ghost().on_click(set_opts(Box::new(|o| {
                    if let Some(l) = &mut o.srt_listen {
                        l.port = l.port.saturating_sub(1).max(1024)
                    }
                }))))
                .child(
                    div()
                        .flex_none()
                        .w(px(60.))
                        .text_center()
                        .text_size(px(12.))
                        .font_family(crate::ui::MONO)
                        .child(l.port.to_string()),
                )
                .child(Button::new("edit-port-up").icon(ui::icon("plus")).xsmall().ghost().on_click(set_opts(Box::new(|o| {
                    if let Some(l) = &mut o.srt_listen {
                        l.port = l.port.saturating_add(1)
                    }
                }))));
            let mut latency = seg();
            for (i, ms) in [120u32, 250, 500].into_iter().enumerate() {
                latency = latency.child(chip(("edit-srt-latency", i), format!("{ms} ms"), l.latency_ms == ms, true).on_click(
                    set_opts(Box::new(move |o| {
                        if let Some(l) = &mut o.srt_listen {
                            l.latency_ms = ms
                        }
                    })),
                ));
            }
            let (status_text, status_color) = match (running, status.players) {
                (true, Some(n)) if n > 0 => (
                    format!("{n} player{} · {:.1} Mbps", if n == 1 { "" } else { "s" }, status.send_kbps as f32 / 1000.0),
                    tok::live(),
                ),
                (true, _) => ("Waiting for a player".to_string(), tok::text_tertiary()),
                _ => ("Opens when you go live".to_string(), tok::text_tertiary()),
            };
            let url = format!("srt://{}:{}", lan_address(), l.port);
            let open = e.srt_pass.read(cx).value().trim().is_empty();
            let copy_url = url.clone();
            connection_listener = Some(
                card("Connection")
                    .children(mode_for_listener)
                    .child(row("Port", Some("The UDP port Lightair listens on. Open it in your router only if players outside your network need to connect."), ports.into_any_element()))
                    .child(row(
                        "Passphrase",
                        Some("Optional. Players must use the same passphrase, and the stream is encrypted (AES). 10 to 79 characters."),
                        div().flex_1().min_w_0().child(Input::new(&e.srt_pass).small().mask_toggle()).into_any_element(),
                    ))
                    .child(row("Latency", Some("How long players wait before showing a frame; more rides out a poor network."), latency.into_any_element()))
                    .child(row(
                        "Status",
                        None,
                        div().text_size(px(12.)).text_color(status_color).child(status_text).into_any_element(),
                    ))
                    .when(open, |d| {
                        d.child(div().text_size(px(11.)).text_color(tok::warn()).child("No passphrase: anyone who can reach the port can watch."))
                    })
                    .child(row(
                        "Players connect to",
                        None,
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).font_family(crate::ui::MONO).child(url))
                            .child(Button::new("edit-srt-copy").label("Copy").xsmall().outline().on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()))
                            }))
                            .into_any_element(),
                    )),
            );
        }
        let connection = card("Connection")
            .children(mode_for_caller)
            .child(server)
            .when(crate::keys::offers_account_key(e.platform.id), |d| {
                d.child(row(
                    "Stream key from",
                    Some("Pasted: the key you copy from the platform, kept in your keychain. Your account: fetched each time you go live through the signed-in account, never stored. New broadcast (YouTube): a fresh broadcast each time, unlisted until you change it, started and ended with the stream."),
                    key_source.into_any_element(),
                ))
            })
            .children(account_row.map(|r| ui::motion::reveal("out-account", 10., on_account, move || div().pl(px(120.)).child(r))))
            .child({
                let key = row("Stream key", None, div().flex_1().min_w_0().child(Input::new(&e.key).small().mask_toggle()).into_any_element());
                ui::motion::reveal("out-key", 10., !on_account, move || key)
            })
            .when(lightair_live::channel_hint(e.platform.id).is_some(), |d| {
                d.child(row(
                    "Chat",
                    Some("The channel whose chat shows in the Chat panel, read without logging in. Empty: the channel of the account signed in under Settings › Connections, if any."),
                    div().flex_1().min_w_0().child(Input::new(&e.chat).small()).into_any_element(),
                ))
            })
            .children(self.sending_row(e.platform.id, e.official_in, cx));
        let connection = connection_listener.unwrap_or(connection);
        let picture_sound = card("Picture & sound")
            .child(row("Canvas", None, shapes.into_any_element()))
            .children(landscape_mismatch(p, workspace, e.canvas).map(|(text, target, label)| {
                canvas_note(
                    "monitor",
                    text,
                    target.map(|to| {
                        Button::new("edit-use-landscape").label(label).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Setup::Edit(e)) = &mut this.setup {
                                e.canvas = to;
                            }
                            cx.notify();
                        }))
                    }),
                )
            }))
            .child(row(
                "Audio",
                Some("What it hears: the master (everything on air), or a mix built from sends, such as one without the music."),
                div().flex_1().min_w_0().child(audio_row).into_any_element(),
            ))
            .when_some(vod_row, |d, vod| {
                d.child(row(
                    "VOD track",
                    Some("A second track Twitch keeps in your VODs and clips instead of the stream's sound: live viewers hear the stream, the VOD gets, say, a mix without copyrighted music."),
                    div().flex_1().min_w_0().child(vod).into_any_element(),
                ))
            });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pb_1()
                    .child(badge(p, 36.))
                    .child(div().flex_1().min_w_0().child(Input::new(&e.name).small()))
                    .child(
                        ui::icon_button("edit-remove", "trash", tok::text_secondary())
                            .tooltip(ui::tip("Remove this destination"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_destination(id, cx))),
                    ),
            )
            .child(connection)
            .child(picture_sound)
            .children(self.dual_format_card(e, workspace, cx))
            .child(quality)
            .children(backup_card)
            .child(reconnect)
            .child(network)
            .child(delay)
    }

    /// The editor's footer: Cancel and Save; asking whether to save, once closed with changes.
    fn edit_footer(&self, e: &Edit, cx: &mut Context<Self>) -> Div {
        let save = Button::new("edit-save").label("Save").small().primary().on_click(cx.listener(|this, _, _, cx| this.save_edit(cx)));
        if e.asking_to_close {
            let name = e.name.read(cx).value().trim().to_string();
            let question = if name.is_empty() { "Save your changes?".to_string() } else { format!("Save your changes to {name}?") };
            return sheet_footer(
                Some(div().truncate().text_size(px(12.)).text_color(tok::text()).child(question)),
                vec![
                    Button::new("edit-discard")
                        .label("Discard")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.setup = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    Button::new("edit-keep")
                        .label("Keep editing")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(Setup::Edit(e)) = &mut this.setup {
                                e.asking_to_close = false;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                    save.into_any_element(),
                ],
            );
        }
        sheet_footer(
            e.error.clone().map(|err| div().text_size(px(12.)).text_color(tok::error()).child(err)),
            vec![
                Button::new("edit-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.setup = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                save.into_any_element(),
            ],
        )
    }

    /// The platforms to start from: a search over every name, then the platforms by region
    /// (popular, this Mac's own country, the rest), a custom server last.
    fn picker(&self, search: &Entity<InputState>, cx: &mut Context<Self>) -> Div {
        let query = search.read(cx).value().to_string();
        let searching = !query.trim().is_empty();
        let tile = |p: &'static Platform, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("platform-{}", p.id)))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(7.))
                .rounded(px(9.))
                .cursor_pointer()
                .bg(tok::bg_raised())
                .border_1()
                .border_color(tok::border())
                .hover(|d| d.bg(tok::bg_selected()).border_color(tok::border_strong()))
                .child(badge(p, 30.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().text_size(px(13.)).text_color(tok::text()).truncate().child(p.name))
                                .when(p.shape == Shape::Vertical, |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .px(px(4.))
                                            .rounded(px(4.))
                                            .bg(tok::bg_selected())
                                            .text_size(px(9.))
                                            .text_color(tok::text_tertiary())
                                            .child("9:16"),
                                    )
                                }),
                        )
                        .when(!p.native.is_empty(), |d| {
                            d.child(div().text_size(px(11.)).text_color(tok::text_tertiary()).truncate().child(p.native))
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.choose(p, window, cx)))
        };
        let grid = |items: Vec<&'static Platform>, cx: &mut Context<Self>| {
            let mut g = div().grid().grid_cols(3).gap_2();
            for p in items {
                g = g.child(tile(p, cx));
            }
            g
        };
        let custom = platforms::custom();
        let custom_row = div()
            .id("platform-custom")
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(9.))
            .cursor_pointer()
            .border_1()
            .border_dashed()
            .border_color(tok::border_strong())
            .hover(|d| d.bg(tok::bg_selected()))
            .child(badge(custom, 30.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(13.)).text_color(tok::text()).child("Custom server"))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child("Any RTMP, RTMPS, SRT or UDP address, or a WHIP endpoint"),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.choose(custom, window, cx)));
        let mut body = div().flex().flex_col().gap_4();
        if searching {
            let found: Vec<&'static Platform> =
                PLATFORMS.iter().filter(|p| p.id != "custom" && platforms::matches(p, &query)).collect();
            if found.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child(format!("No platform called “{}”. Any server works as a custom one:", query.trim())),
                );
            } else {
                body = body.child(grid(found, cx));
            }
        } else {
            for region in platforms::region_order().into_iter().filter(|r| *r != Region::Other) {
                let items: Vec<&'static Platform> = PLATFORMS.iter().filter(|p| p.region == region).collect();
                if items.is_empty() {
                    continue;
                }
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::text_tertiary())
                                .child(region.title().to_uppercase()),
                        )
                        .child(grid(items, cx)),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Add a destination"))
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Where do you want to go live?"))
            .child(Input::new(search).small().prefix(ui::icon("search").size(px(14.)).text_color(tok::text_tertiary())))
            .child(body)
            .child(custom_row)
    }

    /// Whether the destination dialog (adding or editing) is open.
    pub fn dialog_open(&self) -> bool {
        self.setup.is_some()
    }

    /// The Add destination dialog, drawn over the window while open.
    pub fn dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let workspace = self.studio.read(cx).workspace().clone();
        // The vertical canvas asked for has arrived: send it.
        if let Some(Setup::Configure(c)) = &mut self.setup
            && c.want_vertical
            && let Some(f) = workspace.canvases.iter().find(|f| f.height > f.width)
        {
            c.canvas = Some(f.id);
            c.want_vertical = false;
        }
        if self.setup.is_none() {
            SHEET_STEP.with(|s| s.set(None));
        }
        let wide = matches!(self.setup, Some(Setup::Pick(_)));
        // each step's own blocks start at rest
        let step = match self.setup.as_ref()? {
            Setup::Pick(_) => (0, 0),
            Setup::Configure(_) => (1, 0),
            Setup::Edit(e) => {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{:?}", e.id).hash(&mut h);
                (2, h.finish())
            }
        };
        if SHEET_STEP.with(|s| s.replace(Some(step))) != Some(step) {
            ui::motion::forget_reveals(&["out-quality", "out-delay", "out-account", "out-key"]);
        }
        let (body, footer) = match self.setup.as_ref()? {
            Setup::Pick(p) => (self.picker(&p.search.clone(), cx), None),
            Setup::Configure(c) => (self.configure(c, &workspace, cx), Some(self.configure_footer(c, cx))),
            Setup::Edit(e) => (self.edit_view(e, &workspace, cx), Some(self.edit_footer(e, cx))),
        };
        let close = cx.listener(|this, _, _, cx| this.close_dialog(cx));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(48.))
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .on_mouse_down(MouseButton::Left, close)
                .child(
                    div()
                        .id("destination-dialog")
                        .w(px(if wide { 640. } else { 520. }))
                        .max_h(relative(0.88))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // what scrolls; the footer stays under it
                        .child(
                            div()
                                .id("destination-dialog-body")
                                .min_h_0()
                                .scroll_y_with("destination-dialog-body", &self.dialog_scroll)
                                .p_4()
                                .child(body),
                        )
                        .children(footer),
                )
                .into_any_element(),
        )
    }

    /// A platform's details: server, key, the canvas it's sent.
    fn configure(&self, c: &Configure, workspace: &Workspace, cx: &mut Context<Self>) -> Div {
        let p = c.platform;
        let me = cx.entity().downgrade();
        let server_from_account = c.account_key != lightair_model::AccountKey::Pasted
            && crate::keys::account_names_server(p.id)
            && (can_sign_in(p.id) || c.official_in);
        // Server: the account's, a choice where the platform has a list, otherwise pasted.
        let server = match p.servers.len() {
            _ if server_from_account => form_row(
                "Server",
                None,
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("From your account"),
            ),
            0 => form_row("Server URL", None, div().flex_1().min_w_0().child(Input::new(&c.server_input).small())),
            1 => form_row("Server", None, div().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_tertiary()).child(host_of(p.servers[0].1))),
            _ => {
                let current = p.servers[c.server.min(p.servers.len() - 1)].0;
                let selected = c.server;
                form_row(
                    "Server",
                    None,
                    div().flex_1().min_w_0().child(Button::new("server-choice").label(current).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                        move |mut menu, _, _| {
                            for (i, (label, _)) in p.servers.iter().enumerate() {
                                let me = me.clone();
                                menu = menu.item(PopupMenuItem::new(*label).checked(i == selected).on_click(move |_, _, cx| {
                                    if let Some(me) = me.upgrade() {
                                        me.update(cx, |this, cx| {
                                            if let Some(Setup::Configure(c)) = &mut this.setup {
                                                c.server = i;
                                            }
                                            cx.notify();
                                        });
                                    }
                                }));
                            }
                            menu.max_h(px(320.)).scrollable(true)
                        },
                    )),
                )
            }
        };
        let key_link = p.key_link.map(|url| {
            Button::new("key-link")
                .label("Get your stream key")
                .icon(ui::icon("square-arrow-out-up-right"))
                .xsmall()
                .ghost()
                .on_click(move |_, _, cx| cx.open_url(url))
        });
        let key = form_row(
            if p.id == "custom" { "Key or token" } else { "Stream key" },
            Some(format!("Kept in your {}, never in the workspace's files.", crate::ui::KEYCHAIN).into()),
            div().flex_1().min_w_0().child(Input::new(&c.key).small().mask_toggle()),
        );
        // Twitch and YouTube: its own key from the account (signing in here), or a pasted one
        let signs_in = can_sign_in(p.id) || c.official_in;
        let account_choice = crate::keys::offers_account_key(p.id).then(|| {
            let mut choice = segments();
            let mut sources = vec![
                (lightair_model::AccountKey::Account, "Your account", signs_in),
                (lightair_model::AccountKey::Pasted, "Paste a key", true),
            ];
            if p.id.starts_with("youtube") {
                sources.insert(1, (lightair_model::AccountKey::NewBroadcast, "New broadcast each time", signs_in));
            }
            let me = cx.entity().downgrade();
            for (i, (source, label, usable)) in sources.into_iter().enumerate() {
                let me = me.clone();
                choice = choice.child(segment(("cfg-key-source", i), label.to_string(), c.account_key == source, usable).on_click(
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                if let Some(Setup::Configure(c)) = &mut this.setup {
                                    c.account_key = source;
                                }
                                cx.notify();
                            });
                        }
                    },
                ));
            }
            form_row(
                "Stream key from",
                Some(if signs_in {
                    "Your account: fetched each time you go live, never stored. Nothing to paste.".into()
                } else {
                    format!("This copy of Lightair can't sign in to {}: paste its key.", provider_name(p)).into()
                }),
                choice,
            )
        });
        let on_account = c.account_key != lightair_model::AccountKey::Pasted;
        let account_row =
            (signs_in && crate::keys::offers_account_key(p.id)).then(|| self.account_row(p, c.account_key, cx));
        // Canvas: the workspace's canvases, the ones the platform takes marked with a dot.
        let mut shapes = segments();
        for (i, f) in workspace.canvases.iter().enumerate() {
            let id = (f.id != workspace.primary_canvas().id).then_some(f.id);
            let fits = match p.shape {
                Shape::Vertical => f.height > f.width,
                Shape::Landscape => f.width >= f.height,
            };
            shapes = shapes.child(
                segment(("dest-shape", i), format!("{} {}", f.name, aspect_label(f)), c.canvas == id, true)
                    .when(fits && p.id != "custom", |d| d.child(div().size(px(5.)).rounded_full().bg(tok::ok())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Configure(c)) = &mut this.setup {
                            c.canvas = id;
                        }
                        cx.notify();
                    })),
            );
        }
        let shape_tip: Option<SharedString> = (p.id != "custom").then(|| {
            let shape = if p.shape == Shape::Vertical { "vertical" } else { "landscape" };
            let rate = p.max_kbps.map_or(String::new(), |k| format!(" It takes up to {} Mbps.", k / 1000));
            format!("{} wants {shape} video: the canvases that fit have a green dot.{rate}", p.name).into()
        });
        let no_vertical = p.shape == Shape::Vertical && !workspace.canvases.iter().any(|f| f.height > f.width);
        // the reverse: a landscape-only platform (Twitch, YouTube…) sent a vertical canvas
        let mismatch = landscape_mismatch(p, workspace, c.canvas).map(|(text, target, label)| {
            canvas_note(
                "monitor",
                text,
                target.map(|to| {
                    Button::new("use-landscape").label(label).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Setup::Configure(c)) = &mut this.setup {
                            c.canvas = to;
                        }
                        cx.notify();
                    }))
                }),
            )
        });
        let picture = form_card("Picture").child(form_row("Canvas", shape_tip, shapes)).children(mismatch).when(no_vertical, |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_2p5()
                    .rounded(px(8.))
                    .bg(tok::bg_app())
                    .child(ui::icon("smartphone").flex_none().size(px(14.)).text_color(tok::warn()))
                    .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(format!(
                        "{} wants vertical video, and this workspace has no vertical canvas yet.",
                        p.name
                    )))
                    .child(
                        Button::new("add-vertical")
                            .flex_none()
                            .label("Add vertical canvas")
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.request_vertical(cx))),
                    ),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pb_1()
                    .child(badge(p, 40.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(p.name))
                            .child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child(p.help)),
                    )
                    .child(
                        Button::new("change-platform")
                            .flex_none()
                            .label("All platforms")
                            .icon(ui::icon("arrow-left"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx))),
                    ),
            )
            .child(
                form_card("Connection")
                    .child(server)
                    .children(account_choice)
                    .children(account_row.map(|r| ui::motion::reveal("out-account", 10., on_account, move || div().pl(px(120.)).child(r))))
                    .child(ui::motion::reveal("out-key", 10., !on_account, move || {
                        div().flex().flex_col().gap_2p5().child(key).children(key_link.map(|l| div().flex().pl(px(120.)).child(l)))
                    }))
                    .when(lightair_live::channel_hint(p.id).is_some(), |d| {
                        d.child(form_row(
                            "Chat",
                            Some("The channel whose chat shows in the Chat panel, read without logging in. Empty: the signed-in account's channel, or none.".into()),
                            div().flex_1().min_w_0().child(Input::new(&c.chat).small()),
                        ))
                    }),
            )
            .child(picture)
    }

    /// The Add sheet's footer: Cancel and Add.
    fn configure_footer(&self, c: &Configure, cx: &mut Context<Self>) -> Div {
        sheet_footer(
            c.error.clone().map(|err| div().text_size(px(12.)).text_color(tok::error()).child(err)),
            vec![
                Button::new("dest-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.setup = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                Button::new("dest-save")
                    .label(format!("Add {}", c.platform.name))
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                    .into_any_element(),
            ],
        )
    }
}

impl Render for OutputsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // which live destinations share an encoder: the engine's last answer (asked again)
        let streaming = self
            .studio
            .read(cx)
            .workspace()
            .outputs
            .destinations
            .iter()
            .any(|d| runtime().get(OutputKey::Stream(d.id)).state.is_running());
        if streaming {
            self.ask_share_groups(cx);
        } else {
            self.share_groups = None;
        }
        let share_groups = self.share_groups.clone();
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let folder = studio.recording_folder();
        let card = |id: ElementId| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2p5()
                .mx_2()
                .px_2()
                .py_2()
                .rounded(px(8.))
                .hover(|d| d.bg(tok::bg_raised()))
        };
        // a row's name, one line
        let name = |title: String| {
            div().flex_1().min_w_0().text_size(px(13.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(title)
        };
        let status = |(text, color): (String, Hsla)| {
            div().min_w_0().truncate().text_size(px(11.)).font_family(crate::ui::MONO).text_color(color).child(text)
        };

        // ---- Recording: each canvas, recorded or not (Record records all that are on).
        let settings = workspace.outputs.recording.clone();
        let targets = settings.targets(&workspace);
        let several = workspace.canvases.len() > 1;
        let container = settings.container.to_uppercase();
        let folder_name = folder.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let mut recordings = div().flex().flex_col().gap_0p5();
        let take = studio.studio_take_status();
        for (i, f) in workspace.canvases.iter().enumerate() {
            let fid = f.id;
            let on = targets.contains(&fid);
            let st = runtime().get(OutputKey::Recording(fid));
            let running = st.state.is_running();
            // said only while something happens (starting, the time, stopping, an error)
            let state = if st.state == OutputState::Idle { (String::new(), tok::text_tertiary()) } else { status_text(&st.state) };
            recordings = recordings.child(
                {
                    let (o, moving) = dimmed(&ElementId::from(("out-rec", i)), if !on && !running { 0.6 } else { 1.0 });
                    card(("out-rec", i).into()).opacity(o).child(div().absolute().child(ui::motion::ticking(moving)))
                }
                    .child(
                        div()
                            .size(px(28.))
                            .flex_none()
                            .rounded(px(7.))
                            .bg(tok::bg_selected())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(10.)).rounded_full().bg(if running {
                                tok::live()
                            } else {
                                tok::text_tertiary()
                            })),
                    )
                    .child(name(if several { format!("{} {}", f.name, aspect_label(f)) } else { "Recording".into() }))
                    .when(!state.0.is_empty(), |d| d.child(status(state)))
                    // the format and where it goes, or the file's size so far, on hover
                    .tooltip(ui::tip(if running && st.bytes > 0 {
                        format!("{container} · {} so far", crate::storage::bytes(st.bytes, true))
                    } else {
                        format!("{container}, saved to {folder_name}. Click for recording settings.")
                    }))
                    // its settings: a click, or its menu (with the recordings folder)
                    .cursor_pointer()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenRecordingSettings)))
                    .context_menu({
                        let (me, folder) = (cx.entity().downgrade(), folder.clone());
                        move |menu, _, _| {
                            let me = me.clone();
                            let folder = folder.clone();
                            menu.item(PopupMenuItem::new("Recording settings…").icon(ui::icon("settings")).on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |_, cx| cx.emit(OpenRecordingSettings));
                                }
                            }))
                            .item(PopupMenuItem::new("Show recordings").icon(ui::icon("folder-open")).on_click(move |_, _, cx| {
                                let _ = std::fs::create_dir_all(&folder);
                                cx.open_url(&format!("file://{}", folder.to_string_lossy()))
                            }))
                        }
                    })
                    .when(several, |d| {
                        let s2 = settings.clone();
                        let p2 = workspace.clone();
                        d.child(
                            toggle(("rec-toggle", i), on)
                                .tooltip(move |w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(if on {
                                        "Record records this canvas (click to leave it out)"
                                    } else {
                                        "Left out of recording (click to record it too)"
                                    })
                                    .build(w, cx)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    // the switch, not the row's click (settings)
                                    cx.stop_propagation();
                                    let settings = s2.with_canvas(&p2, fid, !on);
                                    this.studio.update(cx, |s, cx| {
                                        let _ = s.execute(Command::SetRecordingSettings { settings }, cx);
                                    })
                                })),
                        )
                    }),
            );
        }
        // Raw: the parts kept beside the videos, while they are
        if let Some((time, paused, pictures, bytes)) = take {
            let s = time.as_secs();
            let (state, colour) = if paused {
                ("Paused".to_string(), tok::warn())
            } else {
                (format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60), tok::live())
            };
            let what = match pictures {
                0 => "Sound files".to_string(),
                1 => "1 picture and the sound files".into(),
                n => format!("{n} pictures and the sound files"),
            };
            recordings = recordings.child(
                card("out-rec-raw".into())
                    .child(
                        div()
                            .size(px(28.))
                            .flex_none()
                            .rounded(px(7.))
                            .bg(tok::bg_selected())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(ui::icon("layers").size(px(14.)).text_color(colour)),
                    )
                    .child(name("Raw".into()))
                    .child(status((state, colour)))
                    .tooltip(ui::tip(if bytes > 0 {
                        format!("Every part, for the Editor: {} · {} so far", what.to_lowercase(), crate::storage::bytes(bytes, true))
                    } else {
                        format!("Every part, for the Editor: {}, saved to {folder_name}", what.to_lowercase())
                    })),
            );
        }
        let open_folder = folder.clone();
        let show_recordings = ui::icon_button("open-recordings", "folder-open", tok::text_secondary())
            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Show recordings").build(w, cx))
            .on_click(move |_, _, cx| {
                let _ = std::fs::create_dir_all(&open_folder);
                cx.open_url(&format!("file://{}", open_folder.to_string_lossy()))
            });

        // ---- Streaming
        let mut streams = div().flex().flex_col().gap_0p5();
        // Which destinations share an encoder: from the engine while live, from the settings before.
        {
            let live_ids: Vec<Id> = workspace
                .outputs
                .destinations
                .iter()
                .filter(|d| runtime().get(OutputKey::Stream(d.id)).state.is_running())
                .map(|d| d.id)
                .collect();
            let live = !live_ids.is_empty();
            let caps = studio.engine().capabilities.encoders.clone();
            let groups: Vec<Vec<Id>> = if live {
                let mut g = share_groups.unwrap_or_default();
                // in the order of the list
                let place = |ids: &Vec<Id>| {
                    ids.iter().filter_map(|id| workspace.outputs.destinations.iter().position(|d| d.id == *id)).min()
                };
                for ids in &mut g {
                    ids.sort_by_key(|id| workspace.outputs.destinations.iter().position(|d| d.id == *id));
                }
                g.sort_by_key(place);
                g
            } else {
                let enabled: Vec<&Destination> = workspace.outputs.destinations.iter().filter(|d| d.enabled).collect();
                crate::encoding::share_groups(&caps, &workspace, &enabled)
            };
            let members: usize = groups.iter().map(Vec::len).sum();
            if members >= 2 || (live && members >= 1) {
                let plural = |n: usize| if n == 1 { "" } else { "s" };
                let heading = if live {
                    format!("Live on {members} · {} encoder{}", groups.len(), plural(groups.len()))
                } else {
                    format!("{members} destinations · {} encoder{}", groups.len(), plural(groups.len()))
                };
                let open = self.encoders_open;
                streams = streams.child(
                    div()
                        .id("encoders-summary")
                        .px_4()
                        .pb_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .hover(|d| d.text_color(tok::text_secondary()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.encoders_open = !this.encoders_open;
                            cx.notify();
                        }))
                        .child(heading)
                        .child(ui::info("encoders-info", ENCODERS_TIP))
                        .child(ui::icon(if open { "chevron-down" } else { "chevron-right" }).size(px(11.))),
                );
                if open {
                    let name_of = |id: Id| {
                        workspace.outputs.destinations.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_default()
                    };
                    // one line an encoder: its number, who it sends to, a mark when its bitrate
                    // follows the connections, its bitrate and size (the rest on hover); the
                    // settings give way first when the panel is narrow
                    let mut list =
                        div().mx_4().mb_1().px_2p5().py_1p5().rounded(px(6.)).bg(tok::bg_raised()).flex().flex_col();
                    for (n, ids) in groups.iter().enumerate() {
                        let d = workspace.outputs.destinations.iter().find(|d| d.id == ids[0]);
                        let (spec, tip, adapts) = d
                            .map(|d| {
                                let cfg = crate::encoding::for_stream(&caps, &workspace, d);
                                let canvas =
                                    d.canvas.and_then(|f| workspace.canvas(f)).unwrap_or(workspace.primary_canvas());
                                (encoder_spec(&cfg, canvas), encoder_detail(&cfg), cfg.adaptive)
                            })
                            .unwrap_or_default();
                        list = list.child(
                            div()
                                .id(("encoder-row", n))
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .gap_2p5()
                                .tooltip(ui::tip(tip))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(18.))
                                        .rounded(px(4.))
                                        .bg(tok::bg_selected())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tok::text_secondary())
                                        .child(format!("{}", n + 1)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(64.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(ids.iter().map(|id| name_of(*id)).collect::<Vec<_>>().join(", ")),
                                )
                                .when(adapts, |row| {
                                    row.child(
                                        ui::icon("activity").flex_none().size(px(12.)).text_color(tok::text_tertiary()),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .font_family(crate::ui::MONO)
                                        .text_color(tok::text_tertiary())
                                        .child(spec),
                                ),
                        );
                    }
                    streams = streams.child(list);
                }
            }
        }
        let count = workspace.outputs.destinations.len();
        let stream_caps = studio.engine().capabilities.encoders.clone();
        for (i, d) in workspace.outputs.destinations.iter().enumerate() {
            let id = d.id;
            let enabled = d.enabled;
            let st = runtime().get(OutputKey::Stream(id));
            let running = st.state.is_running();
            let reconnecting = matches!(st.state, OutputState::Reconnecting { .. });
            let stopping_delayed = st.state == OutputState::Stopping && st.delay_s > 0;
            let live_now = runtime().any_stream_running();
            // (at rest, nothing: the switch already says whether it's used)
            let state =
                if st.state == OutputState::Idle { (String::new(), tok::text_tertiary()) } else { status_of(&st) };
            // Adaptive bitrate has stepped down: say how far, so a thin picture isn't a mystery.
            let state = match st.state {
                OutputState::Active { .. } if st.target_kbps > 0 && st.current_kbps > 0 && st.current_kbps < st.target_kbps => {
                    (format!("{} · {}", state.0, bitrate_step(st.current_kbps, st.target_kbps)), tok::warn())
                }
                _ => state,
            };
            // A destination with a backup stream: where the stream is.
            let on_backup = matches!(st.backup, lightair_host::outputs::BackupState::OnBackup { .. });
            let backup_failed = running && st.backup == lightair_host::outputs::BackupState::BackupFailed;
            let state = match (&st.state, st.backup) {
                (OutputState::Active { .. }, lightair_host::outputs::BackupState::OnBackup { at, .. }) => (
                    format!("On backup · since {} · main down", chrono::DateTime::<chrono::Local>::from(at).format("%H:%M")),
                    tok::warn(),
                ),
                (OutputState::Active { .. }, lightair_host::outputs::BackupState::Ready) => {
                    (format!("{} · backup ready", state.0), state.1)
                }
                (OutputState::Active { .. }, lightair_host::outputs::BackupState::BackupFailed) => {
                    (format!("{} · backup can't connect", state.0), tok::warn())
                }
                (OutputState::Reconnecting { .. }, b) if b != lightair_host::outputs::BackupState::Off => {
                    (format!("{} · main and backup down", state.0), tok::warn())
                }
                _ => state,
            };
            let platform = d
                .platform
                .as_deref()
                .and_then(platforms::by_id)
                .or_else(|| platforms::guess(&d.server))
                .unwrap_or(platforms::custom());
            // Which server, in words where we know it.
            let where_ = if platforms::is_auto(&d.server) {
                // Automatic: which ingest it chose lately, if it has
                match platforms::last_choice() {
                    Some(c) => format!("Automatic · {} · RTMP", c.name),
                    None => "Automatic (nearest) · RTMP".to_string(),
                }
            } else {
                platform
                    .servers
                    .iter()
                    .find(|(_, url)| *url == d.server)
                    .map(|(label, _)| format!("{label} · {}", StreamProtocol::label(&d.server)))
                    .unwrap_or_else(|| format!("{} · {}", host_of(&d.server), StreamProtocol::label(&d.server)))
            };
            let where_ = if st.state.is_running() && st.delay_s > 0 {
                format!("{where_} · delayed {} s", st.delay_s)
            } else {
                where_
            };
            // Drops while live, by cause: the connection's and the encoder's (render lag is global).
            let where_ = if st.state.is_running() && (st.dropped_frames > 0 || st.encoder_skipped > 0) {
                format!(
                    "{where_} · {} dropped (network) · {} skipped (encoder)",
                    st.dropped_frames.max(0),
                    st.encoder_skipped
                )
            } else {
                where_
            };
            streams = streams.child(
                {
                    let (o, moving) = dimmed(&ElementId::from(("out-dest", i)), if enabled { 1.0 } else { 0.6 });
                    card(("out-dest", i).into())
                        .opacity(o)
                        .when(backup_failed, |d| d.border_color(tok::warn()))
                        .child(div().absolute().child(ui::motion::ticking(moving)))
                }
                    .cursor_pointer()
                    // drag to reorder: the order is the order they start in
                    .on_drag(
                        crate::rows::DraggedDestination { id, name: d.name.clone().into() },
                        |row, _, _, cx| cx.new(|_| row.clone()),
                    )
                    .drag_over::<crate::rows::DraggedDestination>(|style, _, _, _| {
                        style.border_t_2().border_color(tok::accent_primary())
                    })
                    .on_drop(cx.listener(move |this, row: &crate::rows::DraggedDestination, _, cx| {
                        if row.id != id {
                            let dragged = row.id;
                            this.studio.update(cx, |s, cx| {
                                let _ = s.execute(Command::MoveDestination { destination: dragged, to: i }, cx);
                            })
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_edit(id, window, cx)))
                    .child(badge(platform, 28.))
                    // only its name; where it goes (the server, Twitch's Dual Format, a delay and
                    // drops while live) is on hover
                    .child(
                        div()
                            .id(("dest-name", i))
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .tooltip(ui::tip(
                                if d.options.enhanced.as_ref().is_some_and(|x| x.vertical_canvas.is_some()) && crate::enhanced::offered(d) {
                                    format!("{where_} · Dual Format")
                                } else {
                                    where_
                                },
                            ))
                            .child(d.name.clone()),
                    )
                    .child(canvas_badge(("dest-canvas", i), &workspace, d.canvas).on_click(cx.listener({
                        let workspace = workspace.clone();
                        let current = d.canvas;
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            let canvas = next_canvas(&workspace, current);
                            this.studio.update(cx, |s, cx| {
                                let _ = s.execute(Command::SetDestinationCanvas { destination: id, canvas }, cx);
                            })
                        }
                    })))
                    .when(!state.0.is_empty(), |row| row.child(status(state)))
                    .when(on_backup, |d| {
                        d.child(
                            Button::new(("dest-back", i)).label("Back to main").xsmall().outline().on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    lightair_host::own_outputs::back_to_main(id);
                                },
                            )),
                        )
                    })
                    .when(reconnecting, |d| {
                        d.child(
                            ui::icon_button(("dest-retry", i), "refresh-cw", tok::text_secondary())
                                .tooltip(ui::tip("Try again now"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.studio.update(cx, |s, cx| s.restart_destination(id, cx))
                                })),
                        )
                    })
                    .child(
                        ui::icon_button(
                            ("dest-go", i),
                            if running { "circle-stop" } else { "play" },
                            if running { tok::live() } else { tok::text_secondary() },
                        )
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(if reconnecting {
                                "Cancel reconnecting (the others carry on)"
                            } else if running {
                                "Stop this destination (the others carry on)"
                            } else if live_now {
                                "Start this destination now"
                            } else {
                                "Go live to this destination only"
                            })
                            .build(w, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.studio.update(cx, |s, cx| {
                                if running {
                                    s.stop_destination(id, cx)
                                } else {
                                    s.start_destination(id, cx)
                                }
                            })
                        })),
                    )
                    .child(
                        toggle(("dest-toggle", i), enabled)
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(match (enabled, live_now) {
                                    (true, false) => "Going live sends here (click to skip it)",
                                    (false, false) => "Skipped when going live (click to use it)",
                                    (true, true) => "Sending here (click to stop and skip it)",
                                    (false, true) => "Skipped (click to start sending here)",
                                })
                                .build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.studio.update(cx, |s, cx| {
                                    let _ = s.execute(
                                        Command::SetDestinationEnabled { destination: id, enabled: !enabled },
                                        cx,
                                    );
                                    // While a stream is on air the switch means "send here":
                                    // turning it on starts it, turning it off stops it.
                                    if runtime().any_stream_running() {
                                        let running = runtime().get(OutputKey::Stream(id)).state.is_running();
                                        if !enabled && !running {
                                            s.start_destination(id, cx);
                                        } else if enabled && running {
                                            s.stop_destination(id, cx);
                                        }
                                    }
                                })
                            })),
                    )
                    .context_menu({
                        let studio = self.studio.downgrade();
                        // the destinations it could take its encoder settings from
                        let others: Vec<Destination> =
                            workspace.outputs.destinations.iter().filter(|o| o.id != id).cloned().collect();
                        let (this_dest, ws) = (d.clone(), workspace.clone());
                        let caps = stream_caps.clone();
                        move |menu, _, _| {
                            let run = |cmd: Command, forget_key: bool| {
                                let studio = studio.clone();
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    if forget_key {
                                        crate::secrets::delete_stream_key(id);
                                    }
                                    if let Some(s) = studio.upgrade() {
                                        s.update(cx, |s, cx| {
                                            let _ = s.execute(cmd.clone(), cx);
                                        });
                                    }
                                }
                            };
                            let act = |f: fn(&mut Studio, Id, &mut Context<Studio>)| {
                                let studio = studio.clone();
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    if let Some(s) = studio.upgrade() {
                                        s.update(cx, |s, cx| f(s, id, cx));
                                    }
                                }
                            };
                            let menu = if stopping_delayed {
                                menu.item(PopupMenuItem::new("Stop now (drop what's held back)").on_click(act(Studio::force_stop_destination)))
                            } else if reconnecting {
                                menu.item(PopupMenuItem::new("Try again now").on_click(act(Studio::restart_destination)))
                                    .item(PopupMenuItem::new("Cancel reconnecting").on_click(act(Studio::stop_destination)))
                            } else if running {
                                menu.item(PopupMenuItem::new("Stop").on_click(act(Studio::stop_destination)))
                                    .item(PopupMenuItem::new("Restart").on_click(act(Studio::restart_destination)))
                            } else if live_now {
                                menu.item(PopupMenuItem::new("Start now").on_click(act(Studio::start_destination)))
                            } else {
                                menu.item(
                                    PopupMenuItem::new("Go live to this one only")
                                        .on_click(act(Studio::start_destination)),
                                )
                            }
                            .separator();
                            // one tap to share an encoder: take another destination's canvas, quality and mix
                            let mut menu = menu;
                            for src in &others {
                                let moved = crate::encoding::matched_to(&ws, &this_dest, src);
                                // (not when it couldn't share anyway: what keeps them apart is the platform's)
                                let can = crate::encoding::why_apart(&caps, &ws, &moved, src).is_none();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("Match settings of {}", src.name))
                                        .disabled(moved == this_dest || !can)
                                        .on_click(run(Command::UpdateDestination { destination: moved }, false)),
                                );
                            }
                            if !others.is_empty() {
                                menu = menu.separator();
                            }
                            menu.item(
                                PopupMenuItem::new(if enabled {
                                    "Skip when going live"
                                } else {
                                    "Use when going live"
                                })
                                .on_click(run(
                                    Command::SetDestinationEnabled { destination: id, enabled: !enabled },
                                    false,
                                )),
                            )
                            .separator()
                            .item(PopupMenuItem::new("Move up").disabled(i == 0).on_click(run(
                                Command::MoveDestination { destination: id, to: i.saturating_sub(1) },
                                false,
                            )))
                            .item(PopupMenuItem::new("Move down").disabled(i + 1 >= count).on_click(run(
                                Command::MoveDestination { destination: id, to: i + 1 },
                                false,
                            )))
                            .separator()
                            .item(
                                PopupMenuItem::new("Remove")
                                    .icon(ui::icon("trash"))
                                    .on_click(run(Command::RemoveDestination { destination: id }, true)),
                            )
                        }
                    }),
            );
        }

        div()
            .id("outputs")
            .flex()
            .flex_col()
            .size_full()
            .scroll_y("outputs")
            .pb_3()
            .child(
                div().flex().items_center().justify_between().pr_3().child(section_label("RECORDING")).child(
                    div().pt_2().flex().gap_0p5().child(show_recordings).child(
                        ui::icon_button("recording-settings", "settings", tok::text_secondary())
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Recording settings").build(w, cx)
                            })
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenRecordingSettings))),
                    ),
                ),
            )
            .child(recordings)
            .child(
                div().flex().items_center().justify_between().pr_3().child(section_label("STREAMING")).child(
                    Button::new("add-destination")
                        .label("Add")
                        .icon(ui::icon("plus"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx))),
                ),
            )
            .child(streams)
    }
}

// ---------------------------------------------------------------- dock panel
impl gpui_kit::component::dock::BasePanel for OutputsPanel {
    fn panel_name(&self) -> &'static str {
        "outputs"
    }
}

impl gpui_kit::component::dock::Panel for OutputsPanel {
    /// None: the tab shows `title` (icon and name).
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::panel_title("radio", "Outputs")
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn toolbar_buttons(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<gpui_kit::component::button::Button>> {
        use gpui_kit::component::Sizable;
        use gpui_kit::component::button::ButtonVariants;
        Some(vec![
            gpui_kit::component::button::Button::new("outputs-add")
                .icon(ui::icon("plus"))
                .ghost()
                .xsmall()
                .tooltip("Add destination")
                .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx))),
        ])
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<gpui_kit::component::dock::PanelEvent> for OutputsPanel {}
impl EventEmitter<AddVerticalCanvas> for OutputsPanel {}
impl EventEmitter<OpenRecordingSettings> for OutputsPanel {}

impl Focusable for OutputsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{Canvas, Id, Workspace, landscape_mismatch};
    use crate::platforms::by_id;

    fn with_vertical() -> (Workspace, Id) {
        let mut ws = Workspace::new("Show");
        let vertical = Canvas::vertical();
        let v = vertical.id;
        ws.canvases.push(vertical);
        (ws, v)
    }

    /// A landscape platform sent the vertical canvas is warned, with the landscape canvas to send
    /// instead (the primary one here).
    #[test]
    fn a_landscape_platform_on_the_vertical_canvas_is_warned_with_the_fix() {
        let (ws, vertical) = with_vertical();
        let twitch = by_id("twitch").unwrap();
        let (text, target, label) = landscape_mismatch(twitch, &ws, Some(vertical)).expect("a warning");
        assert!(text.contains("Twitch") && text.contains("landscape"), "{text}");
        assert_eq!(target, Some(None), "send the primary (landscape) canvas instead");
        assert!(!label.is_empty(), "a one-tap fix");
    }

    /// No warning where nothing's wrong: a landscape platform on a landscape canvas, a vertical
    /// platform on the vertical canvas, a custom server (its shape isn't known).
    #[test]
    fn nothing_is_said_when_the_shapes_match_or_arent_known() {
        let (ws, vertical) = with_vertical();
        assert!(landscape_mismatch(by_id("twitch").unwrap(), &ws, None).is_none());
        assert!(landscape_mismatch(by_id("tiktok").unwrap(), &ws, Some(vertical)).is_none());
        assert!(landscape_mismatch(by_id("custom").unwrap(), &ws, Some(vertical)).is_none());
    }

    /// Only vertical canvases: still warned, but no canvas to offer instead.
    #[test]
    fn with_no_landscape_canvas_the_warning_comes_without_a_fix() {
        let mut ws = Workspace::new("Phone show");
        let vertical = Canvas::vertical();
        let v = vertical.id;
        ws.canvases = vec![vertical];
        let (_, target, label) = landscape_mismatch(by_id("youtube").unwrap(), &ws, Some(v)).expect("a warning");
        assert_eq!((target, label.as_str()), (None, ""));
    }
}
