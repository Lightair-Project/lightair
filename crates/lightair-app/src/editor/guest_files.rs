//! A raw recording's guests' own files in the Editor while they arrive (`lightair_render::guests`).
//!
//! A file still coming is a stand-in where it will be: its clips are drawn with what's here so
//! far in the clip's colour and the rest striped, "Arriving · 72%" (as the guest's page reports
//! the upload); it isn't counted as offline, and the export waits for it. Every 2 s while any is
//! coming the raw recordings' guests are read again on a thread (nothing is drawn unless the
//! numbers change); a file that has come is read and taken in place, no undo step: its clips stay
//! where they are, one still spanning all of its stand-in ends where the file does. When all of a
//! guest's files are here: "Maya's recording arrived", with Show.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::Media;
use lightair_store::raw_guests;

use super::{Done, EditSession};
use crate::ui::{self, tok};

/// How often the files still coming are looked for.
const EVERY: Duration = Duration::from_secs(2);
/// How often what's here so far of one is taken in again (it's read anew each time: its
/// pictures and its sound).
const GROW_EVERY: Duration = Duration::from_secs(10);

/// What the Editor knows of guests' files on their way.
#[derive(Default)]
pub(super) struct Arrivals {
    last: Option<Instant>,
    looking: bool,
    /// How far each one coming was when last drawn (whole per cent; `None`: not known).
    shown: HashMap<Id, Option<u8>>,
    /// "Maya's recording arrived": who, and the medium to show.
    pub(super) arrived: Option<(String, Id)>,
    /// When what's here so far of each was last taken in.
    grown: HashMap<Id, Instant>,
}

impl EditSession {
    /// The project's media still coming: (id, the file it will be, the guest's key, the file it
    /// plays now).
    fn coming(&self) -> Vec<(Id, PathBuf, String, PathBuf)> {
        let Some(p) = self.project.as_ref() else { return Vec::new() };
        p.media
            .iter()
            .filter(|m| m.arriving())
            .filter_map(|m| {
                let g = m.guest()?;
                Some((m.id, g.file.unwrap_or_else(|| m.path.clone()), g.key, m.path.clone()))
            })
            .collect()
    }

    /// How far a file still coming is (0–1), as the guest's page reports the upload; `None`:
    /// not known (the guest isn't on the call now).
    pub(super) fn arriving_progress(m: &Media) -> Option<f32> {
        let g = m.guest()?;
        let up = crate::shell::guests::Facts::of(&g.key).upload.filter(|u| u.rec == g.rec && !u.complete)?;
        (up.total > 0).then(|| (up.here as f64 / up.total as f64).clamp(0.0, 1.0) as f32)
    }

    /// From the watch loop: every 2 s while guests' files are coming, the ones that have come
    /// read (on a thread), and the clips drawn again if how far the others are changed.
    pub(super) fn look_for_arrivals(&mut self, cx: &mut Context<Self>) {
        if self.arrivals.last.is_some_and(|t| t.elapsed() < EVERY) || self.arrivals.looking {
            return;
        }
        self.arrivals.last = Some(Instant::now());
        let coming = self.coming();
        if coming.is_empty() {
            self.arrivals.shown.clear();
            return;
        }
        // how far: drawn again only when a whole per cent changed
        let now: HashMap<Id, Option<u8>> = coming
            .iter()
            .filter_map(|(id, _, _, _)| {
                let m = self.project.as_ref()?.media(*id)?;
                Some((*id, Self::arriving_progress(m).map(|f| (f * 100.0) as u8)))
            })
            .collect();
        if now != self.arrivals.shown {
            self.arrivals.shown = now;
            cx.notify();
        }
        self.arrivals.looking = true;
        // what's here so far taken in again now and then (not while playing: it's read anew)
        let grow: Vec<Id> = coming
            .iter()
            .map(|c| c.0)
            .filter(|id| {
                self.playing.is_none() && self.arrivals.grown.get(id).is_none_or(|t| t.elapsed() >= GROW_EVERY)
            })
            .collect();
        for id in &grow {
            self.arrivals.grown.insert(*id, Instant::now());
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // each recording read once
            let mut read: HashMap<PathBuf, Vec<raw_guests::RawGuest>> = HashMap::new();
            let (mut found, mut grown) = (Vec::new(), Vec::new());
            for (id, path, key, now) in coming {
                let Some(folder) = raw_guests::folder_of(&path) else { continue };
                let guests = read.entry(folder.clone()).or_insert_with(|| raw_guests::read(&folder));
                let Some(g) = guests.iter().find(|g| g.key == key) else { continue };
                // its own file, or one added by hand in its place
                let kind = |f: &raw_guests::GuestFile| f.path == path || (f.added.is_some() && f.here);
                if let Some(f) = g.files.iter().find(|f| f.here && kind(f)) {
                    if let Ok(m) = Media::from_file(&f.path) {
                        found.push((id, m));
                    }
                    continue;
                }
                // more of it here: playable so far
                if grow.contains(&id)
                    && let Some(f) = g.files.iter().find(|f| f.path == path)
                    && let Some((link, _)) = raw_guests::so_far(f)
                    && link != now
                    && let Ok(m) = Media::from_file(&link)
                {
                    grown.push((id, link, m.duration_ms));
                }
            }
            let _ = tx.send(Done::GuestsArrived(found, grown));
        });
    }

    /// Guests' files that have come: taken in place of their stand-ins; and of those still
    /// coming, more that can be played.
    pub(super) fn take_arrivals(
        &mut self,
        found: Vec<(Id, Media)>,
        grown: Vec<(Id, PathBuf, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.arrivals.looking = false;
        if !grown.is_empty() && self.playing.is_none() {
            // (what was read of the earlier name goes)
            for (id, _, _) in &grown {
                if let Some(was) = self.medium(*id).map(|m| m.path.clone()) {
                    self.peaks.retain(|k, _| k.0 != was);
                    self.strips.retain(|k, _| k.0 != was);
                }
            }
            let changed = self.model.apply_unrecorded(|p| {
                for (id, link, here_ms) in grown {
                    if let Some(m) = p.media.iter_mut().find(|m| m.id == id) {
                        m.grew(link, here_ms);
                    }
                }
            });
            if changed && found.is_empty() {
                self.settle(cx);
            }
        }
        if found.is_empty() {
            return;
        }
        // what was read of the stand-ins' files (nothing: they weren't there) is read again
        for (id, m) in &found {
            let was = self.medium(*id).map(|m| m.path.clone());
            for path in [Some(m.path.clone()), was].into_iter().flatten() {
                self.cant_read.forget(&path);
                self.peaks.retain(|k, _| k.0 != path);
                self.strips.retain(|k, _| k.0 != path);
            }
            self.media_list.asked.remove(id);
        }
        let before: Vec<(Id, u64)> =
            found.iter().filter_map(|(id, _)| Some((*id, self.medium(*id)?.duration_ms))).collect();
        // the joined part each played until now goes (its readers read on)
        let finals: Vec<PathBuf> = found.iter().map(|(_, m)| m.path.clone()).collect();
        std::thread::spawn(move || finals.iter().for_each(|f| raw_guests::clear_so_far(f)));
        let changed = self.model.apply_unrecorded(|p| {
            let mut voices: Vec<String> = Vec::new();
            for (id, read) in found.clone() {
                if let Some(m) = p.media.iter_mut().find(|m| m.id == id) {
                    m.path = read.path.clone();
                    m.arrived(read);
                    if let Some(g) = m.guest().filter(|g| g.kind == raw_guests::GuestKind::Voice || g.voice) {
                        voices.push(g.key);
                    }
                }
            }
            // a guest's sound as heard on the call (a normal recording's) is muted now theirs is here
            let calls: Vec<Id> = p
                .media
                .iter()
                .filter(|m| m.call_of().is_some_and(|k| voices.iter().any(|v| v == k)))
                .map(|m| m.id)
                .collect();
            for c in p.canvases.iter_mut() {
                for t in c.sequence.tracks.iter_mut() {
                    for clip in t.clips.iter_mut().filter(|c| calls.contains(&c.media)) {
                        clip.muted = true;
                    }
                }
            }
            // a clip still spanning all of its stand-in ends where the file does (when there's
            // room on its track)
            let lengths: HashMap<Id, (u64, u64)> = before
                .iter()
                .filter_map(|(id, was)| Some((*id, (*was, p.media.iter().find(|m| m.id == *id)?.duration_ms))))
                .collect();
            for c in p.canvases.iter_mut() {
                for t in c.sequence.tracks.iter_mut() {
                    let mut ends: Vec<(usize, u64)> = Vec::new();
                    for (i, clip) in t.clips.iter().enumerate() {
                        if let Some((was, now)) = lengths.get(&clip.media)
                            && clip.out_ms == *was
                            && *now > clip.in_ms
                            && (clip.speed - 1.0).abs() < 1e-3
                        {
                            ends.push((i, *now));
                        }
                    }
                    for (i, now) in ends {
                        let end = t.clips[i].start_ms + (now - t.clips[i].in_ms);
                        let id = t.clips[i].id;
                        if t.free(t.clips[i].start_ms, end, Some(id)) {
                            t.clips[i].out_ms = now;
                        }
                    }
                }
            }
        });
        if !changed {
            return;
        }
        // all of a guest's here: said once
        let names: Vec<(String, Id)> = found
            .iter()
            .filter_map(|(id, _)| {
                let g = self.medium(*id)?.guest()?;
                let still = self.coming().iter().any(|(_, _, k, _)| *k == g.key);
                (!still).then_some((g.name, *id))
            })
            .collect();
        if let Some((name, id)) = names.into_iter().next() {
            self.arrivals.arrived = Some((name, id));
            // it goes by itself after a while
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(8)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.arrivals.arrived.as_ref().is_some_and(|a| a.1 == id) {
                        this.arrivals.arrived = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.settle(cx);
        self.want_checks();
    }

    /// Over a clip whose file is still coming: what's here in its colour, the rest striped with
    /// "Arriving · 72%" (or "Arriving" when how far isn't known).
    pub(super) fn arriving_overlay(m: &Media, c: &lightair_render::sequence::Clip, width: f32) -> AnyElement {
        let f = Self::arriving_progress(m);
        // what's here so far plays: the stripes start where it ends
        let playable = m.guest().and_then(|g| g.here_ms).unwrap_or(0);
        let span = c.out_ms.saturating_sub(c.in_ms).max(1);
        let here = (playable.saturating_sub(c.in_ms) as f32 / span as f32).clamp(0.0, 1.0);
        let label = match f {
            Some(f) => format!("Arriving · {:.0}%", (f * 100.0).floor()),
            None => "Arriving".to_string(),
        };
        let left = (width * here).floor();
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left))
            .right_0()
            .overflow_hidden()
            .bg(tok::bg_raised())
            .when(left > 0.5, |d| d.border_l_1().border_dashed().border_color(rgba(0xFFFFFF60)))
            .child(super::cant_read::hatch(tok::border(), 10.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tok::text())
                    .child(ui::icon("upload").flex_none().size(px(11.)).text_color(tok::text_secondary()))
                    .child(div().min_w_0().truncate().child(label)),
            )
            .into_any_element()
    }

    /// "Maya's recording arrived", with Show (picks their clip and brings it into view).
    pub(super) fn arrived_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, media) = self.arrivals.arrived.clone()?;
        let first = name.split_whitespace().next().unwrap_or(&name).to_string();
        Some(
            div()
                .absolute()
                .bottom(px(12.))
                .left(px(super::HEADER_W + 12.))
                .flex()
                .items_center()
                .gap_2()
                .pl_3()
                .pr_1p5()
                .py_1p5()
                .rounded(px(8.))
                .bg(tok::bg_header())
                .border_1()
                .border_color(tok::border())
                .shadow_lg()
                .child(ui::icon("circle-check").flex_none().size(px(14.)).text_color(tok::ok()))
                .child(div().text_size(px(13.)).whitespace_nowrap().child(format!("{first}'s recording arrived")))
                .child(Button::new("ed-guest-arrived-show").label("Show").xsmall().ghost().on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.arrivals.arrived = None;
                        let clip = this.seq().and_then(|s| {
                            s.tracks
                                .iter()
                                .flat_map(|t| t.clips.iter())
                                .find(|c| c.media == media)
                                .map(|c| (c.id, c.start_ms))
                        });
                        if let Some((c, at)) = clip {
                            this.pick_only(Some(c));
                            this.scroll_ms = at as f32;
                        }
                        cx.notify();
                    },
                )))
                .child(ui::icon_button("ed-guest-arrived-x", "x", tok::text_tertiary()).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.arrivals.arrived = None;
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }

    /// The player's frame while every picture at the playhead is a guest's file whose part
    /// there hasn't come yet: striped, "Maya's camera is still arriving".
    pub(super) fn arriving_frame(&self) -> Option<AnyElement> {
        let seq = self.seq()?;
        let p = self.project.as_ref()?;
        let at = self.playhead;
        let showing: Vec<&lightair_render::sequence::Clip> = seq
            .tracks
            .iter()
            .filter(|t| seq.picture_shown(t))
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.start_ms <= at && at < c.end_ms() && c.content.is_none() && !c.adjustment)
            .collect();
        let mut who = None;
        for c in &showing {
            let m = p.media(c.media)?;
            let g = m.guest().filter(|_| m.arriving())?;
            // (its source time at the playhead, past what's here)
            let source = c.source_at(at)?;
            if source < g.here_ms.unwrap_or(0) {
                return None;
            }
            who.get_or_insert(g);
        }
        let g = who?;
        let first = g.name.split_whitespace().next().unwrap_or(&g.name).to_string();
        let what = if g.kind == raw_guests::GuestKind::Screen { "screen" } else { "camera" };
        let bounds = (*self.player_bounds.borrow())?;
        let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let aspect = seq.size.0.max(1) as f32 / seq.size.1.max(1) as f32;
        let (w, h) = if bw / bh.max(1.0) > aspect { (bh * aspect, bh) } else { (bw, bw / aspect) };
        Some(
            div()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .w(px(w))
                        .h(px(h))
                        .bg(tok::bg_panel())
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px_3()
                        .child(super::cant_read::hatch(tok::border(), 16.))
                        .child(ui::icon("upload").flex_none().size(px(16.)).text_color(tok::text_secondary()))
                        .child(
                            div()
                                .relative()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::text())
                                .child(format!("{first}'s {what} is still arriving")),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Before an export of `from..to`: the first guest whose file there is still coming.
    pub(super) fn arriving_in(&self, from: u64, to: u64) -> Option<String> {
        let p = self.project.as_ref()?;
        let seq = self.seq()?;
        seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.start_ms < to && c.end_ms() > from).find_map(|c| {
            let m = p.media(c.media).filter(|m| m.arriving())?;
            m.guest().map(|g| g.name)
        })
    }
}
