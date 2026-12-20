//! Settings search (docs/plans/settings-search.md). The pages are built as they always are; while
//! a query is typed they're built with a search set here, and `group`, `group_tip`, `row`,
//! `row_status` and `row_line` read it: to count what matches (Collect), to mark matches on the
//! page that's open (Page), or to draw only the matches under "Page › Group" headers (Results).

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::*;

use super::{PAGES, Page, StudioWindow};
use crate::ui::{self, tok};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// Counting the page's matches (nothing drawn).
    Collect,
    /// The page that's open: its matches marked.
    Page,
    /// The results: only the groups with a match, and in them only the rows that match.
    Results,
}

/// Words a row answers to beyond its name and tooltip, by its name.
const ROW_WORDS: &[(&str, &str)] = &[
    ("Appearance", "theme dark light mode colour color"),
    ("Preview frame rate", "fps"),
    ("Frame rate", "fps"),
    ("Sample rate", "hz khz"),
    ("Buffer", "latency delay"),
    ("Target", "lufs loudness"),
    ("Headphones", "monitor"),
    ("Hear", "monitor"),
    ("File type", "container format mp4 mkv mov"),
    ("Encoder", "codec h264 hevc prores av1"),
    ("Quality", "bitrate mbps"),
    ("Bitrate", "mbps quality"),
    ("Resolution", "size 720p 1080p 4k"),
    ("Reconnect", "retry"),
    ("Between tries", "retry"),
    ("Look up servers with", "dns"),
    ("Keep the last moments", "replay buffer"),
    ("Length", "replay buffer"),
    ("Proxies", "performance"),
    ("Beauty on", "skin webcam"),
];

/// Words a whole page answers to beyond its name.
const PAGE_WORDS: &[(Page, &str)] = &[
    (Page::Shortcuts, "hotkey keys keyboard bindings"),
    (Page::Permissions, "privacy access"),
    (Page::Connections, "accounts tokens tips donations"),
    (Page::Remote, "websocket mcp api agents osc tally tsl companion"),
    (Page::CoHost, "agent bot ai"),
    (Page::Midi, "controller"),
    (Page::Voices, "speech tts"),
    (Page::Clips, "replay"),
    (Page::About, "version updates licences"),
];

struct Search {
    mode: Mode,
    query: String,
    page: Page,
    page_hit: bool,
    group: String,
    group_hit: bool,
    /// Collect: rows matched, and the groups they're in.
    rows: usize,
    groups: HashSet<String>,
    /// Results: the groups to draw.
    shown: HashSet<String>,
    window: WeakEntity<StudioWindow>,
}

thread_local! {
    static NOW: RefCell<Option<Search>> = const { RefCell::new(None) };
    /// A page just opened from the results: its first match is scrolled into view in this area.
    static SCROLL_TO: RefCell<Option<ScrollHandle>> = const { RefCell::new(None) };
}

/// The page about to show was opened from the results: bring its first match into view.
pub(super) fn scroll_to_first(area: ScrollHandle) {
    SCROLL_TO.with(|s| *s.borrow_mut() = Some(area));
}

/// Laid over the first marked row when its page was just opened from the results: once the row
/// is placed, its scroll area moves so the row sits near the top (no layout of its own).
pub(super) fn scroll_here(hit: &RowHit) -> Option<AnyElement> {
    if !hit.marked {
        return None;
    }
    let area = SCROLL_TO.with(|s| s.borrow_mut().take())?;
    Some(
        canvas(
            move |row, window, _| {
                let view = area.bounds();
                let max = area.max_offset();
                let offset = area.offset();
                let y = (offset.y - (row.origin.y - view.origin.y - px(16.))).clamp(-max.y, px(0.));
                if y != offset.y {
                    area.set_offset(point(offset.x, y));
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
        .into_any_element(),
    )
}

/// What a page's build found: how many rows match, and the groups they're in.
#[derive(Clone, Default)]
pub(super) struct Found {
    pub(super) rows: usize,
    pub(super) groups: HashSet<String>,
}

/// A page is being built to count or list its matches (not drawn as the open page): what it
/// would start to keep itself fresh (a timer, a watch) waits for the page itself.
pub(crate) fn listing() -> bool {
    NOW.with(|n| n.borrow().as_ref().is_some_and(|s| s.mode != Mode::Page))
}

/// The query as matched: trimmed, lower case.
pub(super) fn normal(query: &str) -> String {
    query.trim().to_ascii_lowercase()
}

/// Builds a page with `query` (already `normal`) set.
pub(super) fn run<R>(
    mode: Mode,
    query: &str,
    page: Page,
    shown: HashSet<String>,
    window: WeakEntity<StudioWindow>,
    build: impl FnOnce() -> R,
) -> (R, Found) {
    let title = PAGES.iter().find(|(p, ..)| *p == page).map_or("", |(_, l, _)| *l);
    let words = PAGE_WORDS.iter().find(|(p, _)| *p == page).map_or("", |(_, w)| *w);
    let page_hit = find(title, query).is_some() || words_hit(words, query);
    let search = Search {
        mode,
        query: query.to_string(),
        page,
        page_hit,
        group: String::new(),
        group_hit: false,
        rows: 0,
        groups: HashSet::new(),
        shown,
        window,
    };
    let before = NOW.with(|n| n.borrow_mut().replace(search));
    let out = build();
    if mode == Mode::Page {
        // a page with no marked row (matched by its name) has nothing to scroll to
        SCROLL_TO.with(|s| s.borrow_mut().take());
    }
    let s = NOW.with(|n| std::mem::replace(&mut *n.borrow_mut(), before));
    let found = s.map(|s| Found { rows: s.rows, groups: s.groups }).unwrap_or_default();
    (out, found)
}

/// What a row shows of the search.
#[derive(Default)]
pub(super) struct RowHit {
    /// The letters of its name that match.
    name: Option<Range<usize>>,
    /// The part of its tooltip that matches, as one line, and the match in it.
    line: Option<(String, Range<usize>)>,
    /// Marked on its page (it matches itself, not only through its group or page).
    pub(super) marked: bool,
    /// Left out of the results.
    pub(super) hidden: bool,
}

/// A row named `label`, with its tooltip (or other words to match) in `detail`.
pub(super) fn row(label: &str, detail: Option<&str>) -> RowHit {
    NOW.with(|n| {
        let mut n = n.borrow_mut();
        let Some(s) = n.as_mut() else { return RowHit::default() };
        let q = s.query.as_str();
        let name = find(label, q);
        let line = if name.is_none() { detail.and_then(|d| find(d, q).map(|r| snippet(d, r))) } else { None };
        let word = ROW_WORDS.iter().any(|(l, w)| *l == label && words_hit(w, q));
        let own = name.is_some() || line.is_some() || word;
        let matched = own || s.group_hit || s.page_hit;
        if matched && s.mode == Mode::Collect {
            s.rows += 1;
            s.groups.insert(s.group.clone());
        }
        RowHit {
            name,
            line: if s.mode == Mode::Collect { None } else { line },
            marked: own && s.mode == Mode::Page,
            hidden: !matched && s.mode == Mode::Results,
        }
    })
}

/// A group titled `title` starts: in the results, its "Page › Group" header (or nothing, when
/// nothing in it matches) in place of its title.
pub(super) fn group(title: &str) -> Option<Div> {
    NOW.with(|n| {
        let mut n = n.borrow_mut();
        let s = n.as_mut()?;
        s.group = title.to_string();
        s.group_hit = find(title, &s.query).is_some();
        if s.mode != Mode::Results {
            return None;
        }
        if !s.shown.contains(title) {
            return Some(div().hidden());
        }
        Some(header(s.page, title, s.window.clone()))
    })
}

/// "PAGE › GROUP" over a group's matches; a click opens the page.
fn header(page: Page, title: &str, window: WeakEntity<StudioWindow>) -> Div {
    let (label, icon) = PAGES.iter().find(|(p, ..)| *p == page).map_or(("", "settings"), |(_, l, i)| (*l, *i));
    div().flex().flex_col().gap_1p5().child(
        div()
            .id(SharedString::from(format!("settings-found-{label}-{title}")))
            .flex()
            .items_center()
            .gap_1()
            .h(px(14.))
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tok::text_tertiary())
            .cursor_pointer()
            .hover(|d| d.text_color(tok::text_secondary()))
            .child(ui::icon(icon).size(px(12.)))
            .child(label.to_uppercase())
            .child(ui::icon("chevron-right").size(px(10.)))
            .child(title.to_uppercase())
            .on_click(move |_, window_, cx| {
                let _ = window.update(cx, |this, cx| this.go_to_settings_page(page, window_, cx));
            }),
    )
}

/// A row's name, its match marked.
pub(super) fn name(label: &str, hit: &RowHit) -> AnyElement {
    match &hit.name {
        Some(r) => StyledText::new(label.to_string()).with_highlights([(r.clone(), mark())]).into_any_element(),
        None => label.to_string().into_any_element(),
    }
}

/// The line under a row's name when its tooltip matched.
pub(super) fn line(hit: &RowHit) -> Option<Div> {
    let (text, r) = hit.line.clone()?;
    Some(
        div()
            .min_w_0()
            .truncate()
            .text_size(px(11.))
            .text_color(tok::text_tertiary())
            .child(StyledText::new(text).with_highlights([(r, mark())])),
    )
}

fn mark() -> HighlightStyle {
    HighlightStyle {
        color: Some(tok::text()),
        background_color: Some(tok::wash_strong()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    }
}

/// Where `q` is in `text`, ignoring case.
fn find(text: &str, q: &str) -> Option<Range<usize>> {
    if q.is_empty() {
        return None;
    }
    text.to_ascii_lowercase().find(q).map(|i| i..i + q.len())
}

/// Whether a word in `words` starts with `q`.
fn words_hit(words: &str, q: &str) -> bool {
    !q.is_empty() && words.split(' ').any(|w| w.starts_with(q))
}

/// About 28 characters before the match (from a word's start, "…" first) and the rest after.
fn snippet(text: &str, r: Range<usize>) -> (String, Range<usize>) {
    let mut start = r.start.saturating_sub(28);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if start == 0 {
        return (text.to_string(), r);
    }
    if let Some(sp) = text[start..r.start].find(' ') {
        start += sp + 1;
    }
    let prefix = "…";
    let shown = format!("{prefix}{}", &text[start..]);
    let at = prefix.len() + r.start - start;
    (shown, at..at + r.len())
}
