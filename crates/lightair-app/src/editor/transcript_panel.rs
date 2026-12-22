//! The Transcript panel (docs/plans/editor-timeline-extras.md, E2-04): the speech of the whole
//! timeline (or of the picked clips) as text, grouped by clip, each word at its timeline time.
//! The word being heard follows the playhead; a click on a word goes there, ⇧-click marks a
//! stretch, and the marked words are cut like the per-clip Words tab cuts them (the picture and
//! its sound together, what follows closing up). Search, the filler and pause counts with their
//! one-step cuts, and Copy / Save as .txt .srt .vtt. Built from each medium's transcript
//! (`words.rs`), mapped to the timeline through each clip's speed and trim, and rebuilt only when
//! an edit changes it.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use lightair_render::speech;
use lightair_render::subtitles::{self, Cue};

use super::docked::{clip_name, empty, scroll};
use super::*;

/// A word on the timeline.
struct W {
    /// Timeline ms.
    a: u64,
    b: u64,
    /// Its place on the clip's medium.
    sa: u64,
    sb: u64,
    text: String,
    filler: bool,
    /// Who said it (its place among the medium's speakers), when a service told them apart.
    speaker: Option<u8>,
    /// Its place among the medium's words (editor/fix_word).
    wi: usize,
    /// A word said again in the speaker's own voice (editor/fix_word): marked.
    changed: bool,
}

/// What the panel's data was worked out for: the project's version, whole timeline or not, the clips.
type DataKey = (u64, bool, Vec<Id>);

enum Body {
    Words(Vec<W>),
    /// Transcribed, and nothing was said.
    Silent,
    Untranscribed(Box<Media>),
}

struct Group {
    clip: Id,
    /// Its medium, and its speakers' names (editor/connections).
    media: Id,
    speakers: Vec<String>,
    name: String,
    start: u64,
    end: u64,
    body: Body,
    /// Source ranges to take out.
    fillers: Vec<(u64, u64)>,
    pauses: Vec<(u64, u64)>,
}

pub(super) struct Data {
    groups: Vec<Group>,
}

impl Data {
    fn fillers(&self) -> usize {
        self.groups.iter().map(|g| g.fillers.len()).sum()
    }

    fn pauses(&self) -> usize {
        self.groups.iter().map(|g| g.pauses.len()).sum()
    }

    fn words(&self) -> impl Iterator<Item = (usize, &W)> {
        self.groups
            .iter()
            .flat_map(|g| match &g.body {
                Body::Words(w) => w.iter(),
                _ => [].iter(),
            })
            .enumerate()
    }
}

/// What the panel keeps between draws.
pub(super) struct Ui {
    search: Option<Entity<InputState>>,
    /// Whole timeline (true) or the picked clips.
    whole: bool,
    /// The word a ⇧-click extends from: its clip and place in the clip's words.
    anchor: Option<(usize, usize)>,
    /// The search hit shown ("3 of 5").
    hit: usize,
    cache: std::cell::RefCell<Option<(DataKey, Rc<Data>)>>,
}

impl Default for Ui {
    fn default() -> Self {
        Ui { search: None, whole: true, anchor: None, hit: 0, cache: Default::default() }
    }
}

impl EditSession {
    /// The words of the clips on the timeline, mapped onto it; rebuilt when the project changed.
    fn transcript_data(&self) -> Rc<Data> {
        let picked = if self.transcript_ui.whole { Vec::new() } else { self.picked_clips() };
        let key = (self.revision, self.transcript_ui.whole, picked.clone());
        if let Some((k, d)) = &*self.transcript_ui.cache.borrow()
            && *k == key
        {
            return d.clone();
        }
        let data = Rc::new(self.build_transcript(&picked));
        *self.transcript_ui.cache.borrow_mut() = Some((key, data.clone()));
        data
    }

    fn build_transcript(&self, picked: &[Id]) -> Data {
        let (Some(seq), Some(view)) = (self.seq(), self.view()) else { return Data { groups: Vec::new() } };
        let mut keep: Option<Vec<Id>> = None;
        if !self.transcript_ui.whole {
            keep = Some(picked.iter().flat_map(|id| seq.linked(*id)).collect());
        }
        let mut clips: Vec<&lightair_render::sequence::Clip> = seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .flat_map(|t| t.clips.iter())
            // (a muted clip says nothing: a changed word's old sound among them)
            .filter(|c| c.content.is_none() && c.compound.is_none() && c.angle.is_none() && !c.adjustment && !c.muted)
            .filter(|c| keep.as_ref().is_none_or(|k| k.contains(&c.id)))
            .collect();
        clips.sort_by_key(|c| c.start_ms);
        let mut seen: Vec<(Id, u64, u64, u64)> = Vec::new();
        let mut groups = Vec::new();
        for c in clips {
            let Some(m) = self.medium(c.media) else { continue };
            let key = (c.media, c.start_ms, c.in_ms, c.out_ms);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            let name = clip_name(&view, c);
            let (start, end) = (c.start_ms, c.end_ms());
            // a word said again (editor/fix_word): its new word, marked
            if let Some(to) = m.extra.get("changed_word").and_then(|v| v["to"].as_str()) {
                let (a, b) = (c.start_ms, c.end_ms());
                let w = W { a, b, sa: c.in_ms, sb: c.out_ms, text: to.to_string(), filler: false, speaker: None, wi: 0, changed: true };
                groups.push(Group { clip: c.id, media: m.id, speakers: Vec::new(), name, start, end, body: Body::Words(vec![w]), fillers: Vec::new(), pauses: Vec::new() });
                continue;
            }
            let Some(t) = &m.transcript else {
                groups.push(Group { clip: c.id, media: m.id, speakers: Vec::new(), name, start, end, body: Body::Untranscribed(Box::new(m.clone())), fillers: Vec::new(), pauses: Vec::new() });
                continue;
            };
            let at = |s: u64| c.start_ms + c.rel_of(s.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64;
            let spk = speech::Speakers::of(m);
            let words: Vec<W> = t
                .words
                .iter()
                .enumerate()
                .filter(|(_, w)| w.end_ms > c.in_ms && w.start_ms < c.out_ms)
                .map(|(i, w)| W { a: at(w.start_ms), b: at(w.end_ms), sa: w.start_ms.max(c.in_ms), sb: w.end_ms.min(c.out_ms), text: w.text.clone(), filler: speech::filler(t, &w.text), speaker: spk.as_ref().and_then(|s| s.of_word.get(i).copied()), wi: i, changed: false })
                .collect();
            let fillers: Vec<(u64, u64)> = words.iter().filter(|w| w.filler).map(|w| (w.sa, w.sb)).collect();
            let mut pauses = Vec::new();
            for p in words.windows(2) {
                if p[1].sa > p[0].sb + 900 {
                    pauses.push((p[0].sb + 150, p[1].sa.saturating_sub(150)));
                }
            }
            let body = if words.is_empty() { Body::Silent } else { Body::Words(words) };
            groups.push(Group { clip: c.id, media: m.id, speakers: spk.map(|s| s.names).unwrap_or_default(), name, start, end, body, fillers, pauses });
        }
        Data { groups }
    }

    /// The word being heard at the playhead (its place among all the words shown).
    pub(super) fn transcript_now(&self) -> Option<usize> {
        let t = self.playhead;
        self.transcript_data().words().find(|(_, w)| t >= w.a && t < w.b).map(|(i, _)| i)
    }

    /// Several clips' ranges cut as one undo step.
    fn cut_ranges(&mut self, per_clip: Vec<(Id, Vec<(u64, u64)>)>, cx: &mut Context<Self>) {
        let alone = !self.linkage;
        let mut removed = 0;
        let per_clip: Vec<(Id, Vec<(u64, u64)>)> = per_clip.into_iter().map(|(c, r)| (c, speech::merge(r))).filter(|(_, r)| !r.is_empty()).collect();
        if per_clip.is_empty() {
            self.note = Some("Nothing to take out.".into());
            cx.notify();
            return;
        }
        self.change(
            |s| {
                for (clip, ranges) in &per_clip {
                    removed += super::model::Model::cut_with_links(s, *clip, ranges, alone);
                }
            },
            cx,
        );
        self.marked.clear();
        self.note = Some(format!("{:.1} s taken out", removed as f32 / 1000.0).into());
        cx.notify();
    }

    fn cut_kind(&mut self, fillers: bool, cx: &mut Context<Self>) {
        let data = self.transcript_data();
        let v = data.groups.iter().map(|g| (g.clip, if fillers { g.fillers.clone() } else { g.pauses.clone() })).collect();
        self.cut_ranges(v, cx);
    }

    fn cut_marked(&mut self, cx: &mut Context<Self>) {
        let mut v: Vec<(Id, Vec<(u64, u64)>)> = Vec::new();
        for (c, a, b) in self.marked.clone() {
            match v.iter_mut().find(|(id, _)| *id == c) {
                Some((_, r)) => r.push((a, b)),
                None => v.push((c, vec![(a, b)])),
            }
        }
        self.cut_ranges(v, cx);
    }

    /// The text of the transcript (a line a paragraph, the time first).
    fn transcript_text(&self) -> String {
        let data = self.transcript_data();
        let mut out = String::new();
        for (a, _, line) in paragraphs(&data) {
            out.push_str(&format!("[{}] {}\n", self.tc(a), line));
        }
        out
    }

    fn save_transcript(&mut self, ext: &str, cx: &mut Context<Self>) {
        let data = self.transcript_data();
        let body = match ext {
            "txt" => self.transcript_text(),
            _ => {
                let cues: Vec<Cue> = paragraphs(&data).into_iter().map(|(a, b, text)| Cue { start_ms: a, end_ms: b, text }).collect();
                if ext == "srt" { subtitles::srt(&cues) } else { subtitles::vtt(&cues) }
            }
        };
        let folder = crate::prefs::load_from(&crate::prefs::path()).editor.export_folder.unwrap_or_else(|| self.studio.read(cx).recording_folder());
        let name = self.project.as_ref().map_or("Transcript".to_string(), |p| format!("{} transcript", p.name));
        let _ = std::fs::create_dir_all(&folder);
        let file = folder.join(format!("{name}.{ext}"));
        self.note = Some(match std::fs::write(&file, body) {
            Ok(()) => format!("Saved {}", file.display()).into(),
            Err(e) => format!("It couldn't be saved: {e}").into(),
        });
        cx.notify();
    }

    /// The panel.
    pub(super) fn transcript_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.project.is_none() {
            return empty("No project open");
        }
        if self.transcript_ui.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search the words"));
            let sub = cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.transcript_ui.hit = 0;
                }
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.transcript_ui.search = Some(input);
        }
        let search = self.transcript_ui.search.clone().unwrap();
        let q = search.read(cx).value().trim().to_lowercase();
        let data = self.transcript_data();
        let hits: Vec<usize> = if q.is_empty() { Vec::new() } else { data.words().filter(|(_, w)| w.text.to_lowercase().contains(&q)).map(|(i, _)| i).collect() };
        let hit = self.transcript_ui.hit.min(hits.len().saturating_sub(1));
        let now = self.transcript_now();
        let (fillers, pauses) = (data.fillers(), data.pauses());
        let me = cx.entity().downgrade();
        let marked: Vec<(Id, u64, u64)> = self.marked.clone();

        let scope = self.segmented(
            SharedString::from("ed-tr-scope"),
            &[("Whole timeline", true), ("This clip", false)],
            self.transcript_ui.whole,
            |this, v, cx| {
                this.transcript_ui.whole = v;
                this.transcript_ui.anchor = None;
                cx.notify();
            },
            cx,
        );
        let menu = {
            let me = me.clone();
            Button::new("ed-tr-menu").icon(ui::icon("ellipsis")).xsmall().ghost().dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str, f: fn(&mut EditSession, &mut Context<EditSession>)| {
                    let me = me.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, f);
                        }
                    })
                };
                menu.item(item("Copy text", |this, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(this.transcript_text()));
                    this.note = Some("Transcript copied".into());
                    cx.notify();
                }))
                .separator()
                .item(item("Save as .txt", |this, cx| this.save_transcript("txt", cx)))
                .item(item("Save as .srt", |this, cx| this.save_transcript("srt", cx)))
                .item(item("Save as .vtt", |this, cx| this.save_transcript("vtt", cx)))
            })
        };
        // who transcribes (editor/connections)
        let engine = self.engine_menu(cx);
        let local = self.transcribe_engine() == "local";
        let step = |id: &'static str, icon: &'static str, up: bool, n: usize, cx: &mut Context<Self>| {
            Button::new(id).icon(ui::icon(icon)).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                if n == 0 {
                    return;
                }
                let cur = this.transcript_ui.hit.min(n - 1);
                this.transcript_ui.hit = if up { (cur + n - 1) % n } else { (cur + 1) % n };
                this.seek_transcript_hit(cx);
            }))
        };

        let header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pt_2()
            .pb_2()
            .border_b_1()
            .border_color(tok::border())
            .child(div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(scope)).child(menu))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&search).xsmall()))
                    .child(div().flex_none().child(engine))
                    .when(!q.is_empty(), |d| {
                        d.child(div().flex_none().text_size(px(11.)).text_color(tok::text_secondary()).child(if hits.is_empty() { "No matches".to_string() } else { format!("{} of {}", hit + 1, hits.len()) }))
                            .child(step("ed-tr-up", "chevron-up", true, hits.len(), cx))
                            .child(step("ed-tr-down", "chevron-down", false, hits.len(), cx))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(self.count_chip("ed-tr-fillers", "Fillers", fillers, "Filler words such as um and uh.", "Cut fillers", true, cx))
                    .child(self.count_chip("ed-tr-pauses", "Pauses", pauses, "Silences longer than 0.9 seconds; each keeps a short beat.", "Cut pauses", false, cx))
                    .when(!marked.is_empty(), |d| {
                        d.child(
                            Button::new("ed-tr-cut-marked")
                                .label(format!("Cut {} marked", marked.len()))
                                .icon(ui::icon("scissors"))
                                .xsmall()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.cut_marked(cx))),
                        )
                    }),
            );

        let mut body = div().flex().flex_col().gap_3().px_3().py_2();
        let mut index = 0usize;
        for (gi, g) in data.groups.iter().enumerate() {
            let head = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(3.)).h(px(14.)).rounded_full().bg(rgb(0x4B7BE5)))
                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_size(px(12.)).child(g.name.clone()))
                .child(div().flex_none().font_family(crate::ui::MONO).text_size(px(10.)).text_color(tok::text_tertiary()).child(format!("{}–{}", short(g.start), short(g.end))));
            let mut group = div().flex().flex_col().gap_1().child(head);
            match &g.body {
                Body::Silent => group = group.child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child("No speech")),
                Body::Untranscribed(m) => {
                    let mid = m.clone();
                    group = group.child(div().flex().child(if self.transcribing.is_some() {
                        Button::new(("ed-tr-go", gi)).label("Listening…").xsmall().outline().loading(true).into_any_element()
                    } else if local && !looks::MODEL_THERE.get() {
                        Button::new(("ed-tr-go", gi))
                            .label("Get speech model")
                            .icon(ui::icon("download"))
                            .xsmall()
                            .outline()
                            .tooltip("142 MB, once: speech is recognised on this computer, never sent anywhere")
                            .on_click(cx.listener(|this, _, _, cx| this.download_model(cx)))
                            .into_any_element()
                    } else {
                        Button::new(("ed-tr-go", gi))
                            .label("Transcribe")
                            .icon(ui::icon("captions"))
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| this.transcribe_medium(&mid, cx)))
                            .into_any_element()
                    }));
                }
                Body::Words(words) => {
                    // paragraphs: a pause of over 0.6 s, or six seconds, starts the next
                    let mut start = 0;
                    let mut said: Option<u8> = None;
                    while start < words.len() {
                        let mut end = start + 1;
                        while end < words.len() && words[end].a < words[end - 1].b + 600 && words[end].b < words[start].a + 6_000 && words[end].speaker == words[start].speaker {
                            end += 1;
                        }
                        // who says it, where it changes
                        if let Some(sp) = words[start].speaker
                            && said != Some(sp)
                            && let Some(name) = g.speakers.get(sp as usize)
                        {
                            said = Some(sp);
                            let chip = self.speaker_chip(g.media, sp, name, gi * 10_000 + start, cx);
                            group = group.child(div().flex().items_center().gap_2().pt_1().child(div().w(px(36.)).flex_none()).child(chip));
                        }
                        let first = words[start].a;
                        let mut line = div().flex().flex_wrap().gap_x_1().gap_y_0p5().flex_1().min_w_0().text_size(px(13.)).line_height(px(20.));
                        for (wi, w) in words.iter().enumerate().take(end).skip(start) {
                            let gidx = index + wi;
                            let (a, sa, sb, clip, media, wnum) = (w.a, w.sa, w.sb, g.clip, g.media, w.wi);
                            // being retyped (editor/fix_word)
                            if let Some(field) = self.fix_field(clip, wnum) {
                                line = line.child(div().w(px(120.)).child(Input::new(&field).xsmall()));
                                continue;
                            }
                            let cut = marked.contains(&(clip, sa, sb));
                            let here = now == Some(gidx);
                            let found = hits.contains(&gidx);
                            let current_hit = hits.get(hit) == Some(&gidx);
                            line = line.child(
                                div()
                                    .id(("ed-tw", gidx))
                                    .px_0p5()
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .when(w.filler, |d| d.border_b_1().border_dashed().border_color(rgb(0xFBBF24)))
                                    .when(w.changed, |d| d.border_1().border_color(rgb(0x4DA3FF)).bg(rgba(0x4DA3FF33)))
                                    .when(found, |d| d.bg(rgba(if current_hit { 0xFBBF2480 } else { 0xFBBF2438 })))
                                    .when(cut, |d| d.line_through().bg(rgba(0xEF444440)).text_color(tok::text_tertiary()))
                                    .when(here, |d| d.bg(tok::text()).text_color(tok::bg_app()))
                                    .hover(|d| d.bg(tok::bg_selected()))
                                    .child(w.text.clone())
                                    .tooltip(ui::tip("Double-click to retype it in your own voice"))
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                        if ev.click_count() == 2 {
                                            this.start_fix(clip, media, wnum, window, cx);
                                        } else {
                                            this.transcript_click(gi, wi, clip, ev.modifiers().shift, a, cx)
                                        }
                                    })),
                            );
                        }
                        group = group.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    div()
                                        .id(("ed-tr-time", gi * 10_000 + start))
                                        .w(px(36.))
                                        .flex_none()
                                        .font_family(crate::ui::MONO)
                                        .text_size(px(10.))
                                        .line_height(px(20.))
                                        .text_color(tok::text_tertiary())
                                        .cursor_pointer()
                                        .child(short(first))
                                        .on_click(cx.listener(move |this, _, _, cx| this.seek(first, cx))),
                                )
                                .child(line),
                        );
                        start = end;
                    }
                    index += words.len();
                }
            }
            body = body.child(group);
        }
        if data.groups.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(div().flex_1().child(empty(if self.transcript_ui.whole { "No sound on the timeline" } else { "Pick a clip with sound" })))
                .into_any_element();
        }
        div().size_full().flex().flex_col().child(header).child(div().flex_1().min_h_0().child(scroll("ed-transcript", body))).into_any_element()
    }

    /// A count chip with its ⓘ and the button that cuts what it counts.
    #[allow(clippy::too_many_arguments)]
    fn count_chip(&self, id: &'static str, label: &'static str, n: usize, hint: &'static str, button: &'static str, fillers: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().px_2().h(px(20.)).flex().items_center().gap_1().rounded_full().bg(tok::bg_app()).border_1().border_color(tok::border()).text_size(px(11.)).child(format!("{label} {n}")).child(ui::info(id, hint)))
            .when(n > 0, |d| {
                d.child(Button::new(SharedString::from(format!("{id}-cut"))).label(button).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| this.cut_kind(fillers, cx))))
            })
    }

    /// A word clicked: the playhead goes there; with ⇧, the words from the last click to this one
    /// (in one clip) are marked to cut.
    fn transcript_click(&mut self, gi: usize, wi: usize, clip: Id, shift: bool, at: u64, cx: &mut Context<Self>) {
        let data = self.transcript_data();
        if shift && let Some((ag, aw)) = self.transcript_ui.anchor.filter(|(ag, _)| *ag == gi) {
            if let Body::Words(words) = &data.groups[gi].body {
                let (lo, hi) = (aw.min(wi), aw.max(wi));
                self.marked.retain(|(c, ..)| *c != clip);
                for w in &words[lo..=hi] {
                    self.marked.push((clip, w.sa, w.sb));
                }
                let _ = ag;
            }
            cx.notify();
            return;
        }
        self.marked.clear();
        self.transcript_ui.anchor = Some((gi, wi));
        self.seek(at, cx);
    }

    fn seek_transcript_hit(&mut self, cx: &mut Context<Self>) {
        let q = self.transcript_ui.search.as_ref().map(|s| s.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let data = self.transcript_data();
        let hits: Vec<u64> = data.words().filter(|(_, w)| !q.is_empty() && w.text.to_lowercase().contains(&q)).map(|(_, w)| w.a).collect();
        if let Some(at) = hits.get(self.transcript_ui.hit.min(hits.len().saturating_sub(1))) {
            self.seek(*at, cx);
        }
    }

    /// For the check driver: `search <text>`, `fillers`, `pauses`, `partial`.
    pub fn check_transcript(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cmd, rest) = what.split_once(' ').unwrap_or((what, ""));
        match cmd {
            "search" => {
                if let Some(s) = self.transcript_ui.search.clone() {
                    let rest = rest.to_string();
                    s.update(cx, |s, cx| s.set_value(rest, window, cx));
                    self.transcript_ui.hit = 0;
                    self.seek_transcript_hit(cx);
                }
            }
            "fillers" => self.cut_kind(true, cx),
            "pauses" => self.cut_kind(false, cx),
            "mark" => {
                // the first clip's second to fourth words, as a ⇧-click range
                self.transcript_click(0, 1, self.transcript_data().groups.first().map_or(Id::nil(), |g| g.clip), false, 0, cx);
                let clip = self.transcript_data().groups.first().map_or(Id::nil(), |g| g.clip);
                self.transcript_click(0, 3, clip, true, 0, cx);
            }
            "cut-marked" => self.cut_marked(cx),
            // (every sound file's words made up: one each half second, numbered)
            "made" => self.change_project(
                |p| {
                    for m in p.media.iter_mut().filter(|m| m.kind == MediaKind::Audio) {
                        let word = |n: u64| speech::Word { start_ms: n * 500 + 50, end_ms: n * 500 + 400, text: format!("word{n}") };
                        let words = (0..m.duration_ms / 500).map(word).collect();
                        m.transcript = Some(speech::Transcript { language: "en".into(), words });
                    }
                },
                cx,
            ),
            _ => {}
        }
        cx.notify();
    }
}

/// The transcript as paragraphs: where each starts and ends on the timeline, and its words.
fn paragraphs(data: &Data) -> Vec<(u64, u64, String)> {
    let mut out = Vec::new();
    for g in &data.groups {
        let Body::Words(words) = &g.body else { continue };
        out.extend(speech::lines(words.iter().map(|w| (w.a, w.b, w.text.as_str())), 70));
    }
    out
}
