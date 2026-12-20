//! Proxies on demand (docs/plans/editor-media.md, E2-08): Media › Proxies… makes smaller copies
//! of chosen clips at a chosen size and format, in the background, with a strip at the foot of
//! the Media panel (how far, time left, Stop). The player and scrubbing read them while editing;
//! exports always read the originals. Clips over 1080p still get theirs automatically.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::component::Disableable;
use lightair_render::media_facts::{ProxyChoice, ProxyFormat, ProxySize};

use super::sheets::{bytes, sheet_row};
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Selected,
    Large,
    All,
}

pub(super) struct ProxySheet {
    size: ProxySize,
    scope: Scope,
    format: ProxyFormat,
    use_proxies: bool,
}

pub(super) struct Queue {
    pub sheet: Option<ProxySheet>,
    /// Stops the proxy being made (the strip's Stop).
    pub stop: Arc<AtomicBool>,
    /// Stopped: the queue isn't taken up again until the next Make proxies.
    pub halted: bool,
    total: usize,
    pub done: usize,
    started: Option<Instant>,
}

impl Default for Queue {
    fn default() -> Self {
        Queue { sheet: None, stop: Arc::new(AtomicBool::new(false)), halted: false, total: 0, done: 0, started: None }
    }
}

impl EditSession {
    /// Media › Proxies…
    pub(super) fn open_proxies(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.project else { return };
        let selected = !self.proxy_targets(Scope::Selected).is_empty();
        let choice = p.media.iter().find_map(|m| m.proxy_choice());
        self.proxy_q.sheet = Some(ProxySheet {
            size: choice.map_or(ProxySize::Half, |c| c.size),
            scope: if selected { Scope::Selected } else { Scope::Large },
            format: choice.map_or_else(|| ProxyFormat::offered()[0], |c| c.format),
            use_proxies: p.proxies,
        });
        cx.notify();
    }

    fn close_proxies(&mut self, cx: &mut Context<Self>) {
        self.proxy_q.sheet = None;
        cx.notify();
    }

    /// The video media a scope means.
    fn proxy_targets(&self, scope: Scope) -> Vec<Id> {
        let Some(p) = &self.project else { return Vec::new() };
        let videos = p.media.iter().filter(|m| m.kind == MediaKind::Video);
        match scope {
            Scope::All => videos.map(|m| m.id).collect(),
            Scope::Large => videos.filter(|m| m.width > 1920 || m.height > 1080).map(|m| m.id).collect(),
            Scope::Selected => {
                let mut ids: Vec<Id> = self.picked_clips().into_iter().filter_map(|c| self.seq().and_then(|s| s.clip(c)).map(|c| c.media)).collect();
                ids.extend(self.media_list.picked.iter().copied());
                ids.retain(|id| p.media.iter().any(|m| m.id == *id && m.kind == MediaKind::Video));
                ids.sort();
                ids.dedup();
                ids
            }
        }
    }

    /// Make proxies: asks for them on the chosen media and starts the queue.
    fn make_chosen_proxies(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.proxy_q.sheet.take() else { return };
        let ids = self.proxy_targets(s.scope);
        let choice = ProxyChoice { size: s.size, format: s.format };
        self.change_project(
            |p| {
                p.proxies = s.use_proxies;
                for m in p.media.iter_mut().filter(|m| ids.contains(&m.id)) {
                    m.set_proxy_choice(Some(choice));
                }
            },
            cx,
        );
        let missing = self.project.as_ref().map_or(0, |p| p.proxies_missing().len());
        self.proxy_q.total = missing + usize::from(self.proxying.is_some());
        self.proxy_q.done = 0;
        self.proxy_q.started = Some(Instant::now());
        self.proxy_q.halted = false;
        self.proxy_q.stop.store(false, Ordering::Relaxed);
        self.proxy_failed.clear();
        self.make_proxies(cx);
        cx.notify();
    }

    /// The strip's Stop: the proxy being made is dropped and no more are started.
    pub(super) fn stop_proxies(&mut self, cx: &mut Context<Self>) {
        self.proxy_q.halted = true;
        self.proxy_q.stop.store(true, Ordering::Relaxed);
        cx.notify();
    }

    /// A proxy finished (or failed): counted.
    pub(super) fn proxy_counted(&mut self) {
        self.proxy_q.done += 1;
        if self.proxying.is_none() && self.project.as_ref().is_none_or(|p| p.proxies_missing().is_empty()) {
            self.proxy_q.total = 0;
        }
    }

    /// The strip at the foot of the Media panel while proxies are being made.
    pub(super) fn proxy_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, f) = self.proxying.clone()?;
        let q = &self.proxy_q;
        let total = q.total.max(q.done + 1);
        let whole = ((q.done as f32 + f) / total as f32).clamp(0.0, 1.0);
        let left = q.started.filter(|_| whole > 0.02).map(|t| (t.elapsed().as_secs_f32() * (1.0 - whole) / whole) as u64);
        let id = ElementId::from("ed-proxy-bar");
        let now = Instant::now();
        let e = ui::motion::remembered(&id, whole, now);
        let shown = e.value(now);
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(tok::border())
                .text_size(px(11.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().text_color(tok::text_secondary()).child(format!("Proxies · {} of {}{} · {}", (q.done + 1).min(total), total, left.map_or(String::new(), |s| format!(" · {}:{:02} left", s / 60, s % 60)), name)))
                        .child(Button::new("ed-proxy-stop").label("Stop").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| this.stop_proxies(cx)))),
                )
                .child(div().h(px(3.)).rounded_full().bg(tok::bg_app()).child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(shown.clamp(0.0, 1.0)))).id(id))
                .child(ui::motion::ticking(e.moving(now)))
                .into_any_element(),
        )
    }

    /// The Proxies sheet, when open.
    pub(super) fn proxies_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.proxy_q.sheet.as_ref()?;
        let (size, scope, format, use_proxies) = (s.size, s.scope, s.format, s.use_proxies);
        let ids = self.proxy_targets(scope);
        let p = self.project.as_ref()?;
        let media: Vec<&Media> = p.media.iter().filter(|m| ids.contains(&m.id)).collect();
        let (mut total, mut secs) = (0.0f64, 0.0f64);
        for m in &media {
            let fps = m.facts().map_or(30.0, |f| if f.rate.0 > 0 { f.rate.0 as f64 / f.rate.1 as f64 } else { 30.0 });
            let seconds = m.duration_ms as f64 / 1000.0;
            total += format.bytes_per_second(size.of((m.width, m.height)), fps) * seconds;
            secs += seconds;
        }
        let minutes = (secs / 4.0 / 60.0).ceil().max(1.0) as u64;
        let selected = self.proxy_targets(Scope::Selected).len();
        let summary = if media.is_empty() { "No clips to make proxies for.".to_string() } else { format!("{} clip{} · about {} · Done in about {} min{}", media.len(), if media.len() == 1 { "" } else { "s" }, bytes(total as u64), minutes, if scope == Scope::Selected { String::new() } else { format!(" ({selected} selected)") }) };
        let formats: Vec<(&'static str, ProxyFormat)> = ProxyFormat::offered().into_iter().map(|f| (f.label(), f)).collect();
        let sizes: Vec<(&'static str, ProxySize)> = ProxySize::ALL.into_iter().map(|s| (s.label(), s)).collect();
        let scopes: Vec<(&'static str, Scope)> = vec![
            ("Selected", Scope::Selected),
            ("Over 1080p", Scope::Large),
            ("All clips", Scope::All),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(sheet_row("Size", Some("Smaller proxies play more easily and take less space. The picture you export always comes from the originals."), self.segmented(SharedString::from("ed-px-size"), &sizes, size, |this, v, cx| {
                if let Some(s) = &mut this.proxy_q.sheet {
                    s.size = v;
                }
                cx.notify();
            }, cx).flex_1()))
            .child(sheet_row("Make for", None, self.segmented(SharedString::from("ed-px-scope"), &scopes, scope, |this, v, cx| {
                if let Some(s) = &mut this.proxy_q.sheet {
                    s.scope = v;
                }
                cx.notify();
            }, cx).flex_1()))
            .child(sheet_row("Format", None, self.segmented(SharedString::from("ed-px-format"), &formats, format, |this, v, cx| {
                if let Some(s) = &mut this.proxy_q.sheet {
                    s.format = v;
                }
                cx.notify();
            }, cx).flex_1()))
            .child(sheet_row("Use while editing", Some("Playback and scrubbing use proxies; exports never do."), self.segmented(SharedString::from("ed-px-use"), &[("On", true), ("Off", false)], use_proxies, |this, v, cx| {
                if let Some(s) = &mut this.proxy_q.sheet {
                    s.use_proxies = v;
                }
                cx.notify();
            }, cx).w(px(120.))))
            .child(div().pt_2().text_size(px(11.)).text_color(tok::text_tertiary()).child(summary));
        let footer = div()
            .flex()
            .gap_2()
            .child(Button::new("ed-px-cancel").label("Cancel").small().ghost().on_click(cx.listener(|this, _, _, cx| this.close_proxies(cx))))
            .child(Button::new("ed-px-go").label("Make proxies").small().primary().disabled(media.is_empty()).on_click(cx.listener(|this, _, _, cx| this.make_chosen_proxies(cx))));
        Some(self.sheet("ed-proxies-sheet", "Proxies", 480.0, body, footer, |this, cx| this.close_proxies(cx), cx))
    }

    /// For the check driver: `open`, `size <quarter|half|720|540>`, `scope <selected|large|all>`, `format <h264|hevc|prores>`, `make`, `close`.
    pub fn check_proxies(&mut self, what: &str, cx: &mut Context<Self>) {
        let mut it = what.split_whitespace();
        match (it.next(), it.next()) {
            (Some("open"), _) => self.open_proxies(cx),
            (Some("make"), _) => self.make_chosen_proxies(cx),
            (Some("close"), _) => self.close_proxies(cx),
            (Some(k), Some(v)) => {
                if let Some(s) = &mut self.proxy_q.sheet {
                    match (k, v) {
                        ("size", "quarter") => s.size = ProxySize::Quarter,
                        ("size", "half") => s.size = ProxySize::Half,
                        ("size", "720") => s.size = ProxySize::P720,
                        ("size", "540") => s.size = ProxySize::P540,
                        ("scope", "selected") => s.scope = Scope::Selected,
                        ("scope", "large") => s.scope = Scope::Large,
                        ("scope", "all") => s.scope = Scope::All,
                        ("format", "h264") => s.format = ProxyFormat::H264,
                        ("format", "hevc") => s.format = ProxyFormat::Hevc,
                        ("format", "prores") => s.format = ProxyFormat::ProRes,
                        _ => {}
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }
}

impl EditSession {
    /// Asks for proxies on `ids` and starts the queue (the Remote API's way to Make proxies);
    /// how many clips.
    pub(super) fn proxies_for(&mut self, ids: Vec<Id>, size: ProxySize, format: ProxyFormat, use_proxies: Option<bool>, cx: &mut Context<Self>) -> usize {
        let choice = ProxyChoice { size, format };
        let n = ids.len();
        self.change_project(
            |p| {
                if let Some(u) = use_proxies {
                    p.proxies = u;
                }
                for m in p.media.iter_mut().filter(|m| ids.contains(&m.id)) {
                    m.set_proxy_choice(Some(choice));
                }
            },
            cx,
        );
        self.proxy_q.total = self.project.as_ref().map_or(0, |p| p.proxies_missing().len()) + usize::from(self.proxying.is_some());
        self.proxy_q.done = 0;
        self.proxy_q.started = Some(Instant::now());
        self.proxy_q.halted = false;
        self.proxy_q.stop.store(false, Ordering::Relaxed);
        self.proxy_failed.clear();
        self.make_proxies(cx);
        n
    }

    pub(super) fn proxies_status(&self) -> serde_json::Value {
        let Some(p) = &self.project else { return serde_json::json!({}) };
        let made = p.media.iter().filter(|m| m.proxy().is_some()).count();
        serde_json::json!({
            "making": self.proxying.as_ref().map(|(n, f)| serde_json::json!({"name": n.to_string(), "fraction": f})),
            "waiting": p.proxies_missing().len(),
            "made": made,
            "proxies": p.media.iter().filter_map(|m| m.proxy().map(|f| serde_json::json!({"media": m.id, "file": f, "choice": m.proxy_choice()}))).collect::<Vec<_>>(),
        })
    }
}
