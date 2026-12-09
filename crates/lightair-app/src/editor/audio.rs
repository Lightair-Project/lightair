//! Sound in the Editor (docs/plans/video-editor.md, phase 4): waveforms on clips, the Audio
//! panel (music and sounds), the inspector's volume, volume keys, fades, detaching a video's
//! sound and cleaning up voices (made on a thread, then mixed in their place).

use super::*;
use lightair_render::sequence::{Clip, VoiceClean, VolumeKey};

/// Voice clean-up strengths offered: (name, amount; negative: off).
const VOICE: [(&str, i32); 4] = [("Off", -1), ("Light", 25), ("Medium", 50), ("Strong", 85)];

impl EditSession {
    /// Waveforms for the clips on audio tracks, read on threads (once per file).
    pub(super) fn want_peaks(&mut self) {
        let Some(seq) = self.view() else { return };
        // a file and which of its audio tracks
        // everything each sound clip plays (a studio_take's track files, a file's tracks)
        let mut wanted: Vec<(PathBuf, Option<u32>)> = seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .flat_map(|t| t.clips.iter())
            .flat_map(|c| match c.compound.and_then(|id| seq.nested(id)) {
                // a compound clip of sound: what its clips play
                Some(nested) => nested
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .flat_map(|ic| lightair_render::sound::sources(nested, ic, false))
                    .collect::<Vec<_>>(),
                None => lightair_render::sound::sources(seq, c, false),
            })
            .filter(|k| !self.peaks.contains_key(k))
            .collect();
        wanted.dedup();
        for key in wanted {
            if self.peaks.contains_key(&key) {
                continue;
            }
            self.peaks.insert(key.clone(), None);
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let p = lightair_render::sound::peaks_of(&key.0, key.1).ok().map(Arc::new);
                let _ = tx.send(Done::Peaks(key, p));
            });
        }
    }

    /// A clip's sound, as peaks of its sources added together (as they're mixed); `None` until
    /// they've been read (or when it has none).
    fn clip_peaks(&self, seq: lightair_render::sequence::SeqRef, c: &Clip) -> Option<Peaks> {
        let sources = lightair_render::sound::sources(seq, c, false);
        let all: Vec<Peaks> = sources.iter().map(|k| self.peaks.get(k).cloned().flatten()).collect::<Option<Vec<_>>>()?;
        match all.len() {
            0 => None,
            1 => Some(all[0].clone()),
            // added together once (a file's peaks don't change once read)
            _ => Some(
                self.combined_peaks
                    .borrow_mut()
                    .entry(sources)
                    .or_insert_with(|| {
                        Arc::new(lightair_render::sound::combine(&all.iter().map(|p| p.as_slice()).collect::<Vec<_>>()))
                    })
                    .clone(),
            ),
        }
    }

    /// A clip's waveform, shaped by its volume and fades, for the visible part of the clip
    /// (`left`, `width`: its place in the lane). A compound clip's is its clips' inside it, as
    /// it plays them.
    pub(super) fn wave(&self, c: &Clip, _media: Option<&Media>, left: f32, width: f32, height: f32) -> Option<AnyElement> {
        let seq = self.view()?;
        let per = lightair_render::sound::PEAKS_PER_SECOND as f32;
        // the loudest peak of `p` between `s0` and `s1` (ms in its file)
        let peak_of = |p: &Peaks, s0: f32, s1: f32| {
            let a = (s0.max(0.0) / 1000.0 * per) as usize;
            let b = ((s1.max(0.0) / 1000.0 * per) as usize).max(a + 1);
            p.get(a..b.min(p.len())).map_or(0.0, |p| p.iter().fold(0f32, |m, v| m.max(*v)))
        };
        // what it plays: its own sound, or (a compound clip) each sounding clip inside, with its peaks
        let inner: Vec<(Clip, Peaks)> = match c.compound.and_then(|id| seq.nested(id)) {
            Some(nested) => nested
                .tracks
                .iter()
                .filter(|t| !t.muted)
                .flat_map(|t| t.clips.iter())
                .filter(|ic| !ic.muted)
                .filter_map(|ic| Some((ic.clone(), self.clip_peaks(nested, ic)?)))
                .collect(),
            None => vec![(c.clone(), self.clip_peaks(seq, c)?)],
        };
        if inner.is_empty() {
            return None;
        }
        let pps = self.pps();
        let (from, to) = ((-left).max(0.0), width.min(4000.0 - left));
        let mut bars: Vec<(f32, f32)> = Vec::new();
        let mut x = (from / 2.0).floor() * 2.0;
        while x < to {
            let t0 = c.start_ms as f32 + x / pps * 1000.0;
            let t1 = t0 + 2.0 / pps * 1000.0;
            let peak = if c.compound.is_some() {
                // the compound's own time, then each clip's file time there
                let (u0, u1) = (c.in_ms as f32 + (t0 - c.start_ms as f32) * c.speed, c.in_ms as f32 + (t1 - c.start_ms as f32) * c.speed);
                inner
                    .iter()
                    .filter(|(ic, _)| (ic.start_ms as f32) < u1 && u0 < ic.end_ms() as f32)
                    .map(|(ic, p)| {
                        let s = |u: f32| ic.in_ms as f32 + (u - ic.start_ms as f32) * ic.speed;
                        peak_of(p, s(u0), s(u1)) * ic.gain_at(u0.max(0.0) as u64)
                    })
                    .fold(0f32, f32::max)
            } else {
                let s = |t: f32| c.in_ms as f32 + (t - c.start_ms as f32) * c.speed;
                peak_of(&inner[0].1, s(t0), s(t1))
            };
            // drawn in decibels (48 dB tall), as editors do: quiet sound still shows
            let level = peak * c.gain_at(t0 as u64);
            let db = if level > 0.0 { 20.0 * level.log10() } else { -96.0 };
            bars.push((x, ((db + 48.0) / 48.0).clamp(0.0, 1.0)));
            x += 2.0;
        }
        let colour = if c.muted { rgba(0xFFFFFF40) } else { rgba(0xBFDBFEE0) };
        Some(
            canvas(
                move |_, _, _| {},
                move |b, _, window, _| {
                    let mid = b.origin.y + b.size.height / 2.0;
                    let full = f32::from(b.size.height) * 0.9;
                    for (x, v) in &bars {
                        let h = (full * v).max(1.0);
                        window.paint_quad(fill(Bounds::new(point(b.origin.x + px(*x), mid - px(h / 2.0)), size(px(1.5), px(h))), colour));
                    }
                },
            )
            .absolute()
            .left_0()
            .top(px(height * 0.3))
            .w(px(width))
            .h(px(height * 0.62))
            .into_any_element(),
        )
    }

    /// Voices asked for and not cleaned yet: cleaned on a thread.
    pub(super) fn clean_voices(&mut self, cx: &mut Context<Self>) {
        if self.cleaning {
            return;
        }
        let Some(o) = self.owned() else { return };
        if lightair_render::sound::sounds_to_make(o.view()).is_empty() {
            return;
        }
        self.cleaning = true;
        self.note = Some("Cleaning up the voice…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = lightair_render::sound::prepare(o.view()).map_err(|e| e.to_string());
            let _ = tx.send(Done::Cleaned(r));
        });
        cx.notify();
    }

    pub(super) fn take_cleaned(&mut self, r: Result<(), String>, cx: &mut Context<Self>) {
        self.cleaning = false;
        self.note = Some(match r {
            Ok(()) => "The voice is cleaned up.".into(),
            Err(e) => format!("The voice couldn't be cleaned up: {e}").into(),
        });
        // asked for more meanwhile?
        self.clean_voices(cx);
        cx.notify();
    }

    // ------------------------------------------------------------ the media panel's Audio tab

    pub(super) fn audio_tab(&self, cx: &mut Context<Self>) -> Div {
        let sounds: Vec<Media> = self.view().map(|s| s.media.iter().filter(|m| m.kind == MediaKind::Audio).cloned().collect()).unwrap_or_default();
        let mut list = div().flex().flex_col().gap_1();
        for (n, m) in sounds.iter().enumerate() {
            let (id, name) = (m.id, m.name.clone());
            let drag = DraggedMedia::new(name.clone(), MediaSource::Media(id), None, "music", &self.drag_hidden);
            list = list.child(
                div()
                    .id(("ed-snd", n))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(ui::icon("music").size(px(14.)).text_color(tok::text_secondary()))
                    .child(div().flex_1().min_w_0().text_size(px(12.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(short(m.duration_ms)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let at = this.playhead;
                        this.add(MediaSource::Media(id), Some(at), None, cx)
                    }))
                    .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone())),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child(heading_hint("MUSIC AND SOUNDS", "Import music, voice-overs or sound effects: they're added at the playhead on an audio track.")))
                    .child(Button::new("ed-import-snd").label("Import").icon(ui::icon("plus")).xsmall().outline().on_click(cx.listener(|this, _, w, cx| this.import(w, cx)))),
            )
            .child(if sounds.is_empty() { line("Music and sounds you import appear here.") } else { list })
    }

    // ------------------------------------------------------------ the inspector

    pub(super) fn audio_section(&self, c: &Clip, m: Option<&Media>, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let t = self.playhead;
        let on_video = self.seq().and_then(|s| s.find(cid)).is_some_and(|(ti, _)| self.seq().is_some_and(|s| s.tracks[ti].kind == TrackKind::Video));
        let detachable = on_video && m.is_some_and(|m| !m.audio.is_empty()) && !c.muted;
        let voice = c.voice.map_or(-1, |v| (v.amount * 100.0).round() as i32);
        let podcast = c.voice.is_some_and(|v| v.podcast);
        let isolate = c.voice.is_some_and(|v| v.isolate);
        let _ = t;
        body.child(label("VOLUME"))
            .child(self.keyed(c, "volume", "Volume", std::rc::Rc::new(|v| format!("{:.0}%", v * 100.0)), 0.1, (0.0, 4.0), cx))
            .child(self.chips("ed-mute", &[("Sound on", false), ("Muted", true)], c.muted, move |this, v, cx| {
                this.change(|s| if let Some(c) = s.clip_mut(cid) { c.muted = v }, cx)
            }, cx))
            .map(|b| self.fades_section(c, b, cx))
            .child(label_hint("UNDER VOICES", "Music: turned down while the other clips' sound plays, back up after."))
            .child(self.chips("ed-duck", &[("As it is", false), ("Turned down", true)], c.duck, move |this, v, cx| {
                this.change(|s| if let Some(c) = s.clip_mut(cid) { c.duck = v }, cx)
            }, cx))
            .map(|b| self.duck_note(c, b, cx))
            // (a voice's clean-up is made from its file: a compound clip has none of its own)
            .when(m.is_some(), |d| {
                d.child(label_hint(
                    "CLEAN UP VOICE",
                    if isolate {
                        "Only the voice is kept (a neural model removes noise, music, other people and echo), then a gate, harsh s-sounds, tone and level; made once on this computer."
                    } else {
                        "Noise, a gate, harsh s-sounds, tone and level, as the live mixer's Voice Clarity; made once on this computer."
                    },
                ))
            })
            .when(m.is_some(), |d| d.child(self.chips("ed-voice", &VOICE, voice, move |this, v, cx| {
                this.change(
                    |s| {
                        if let Some(c) = s.clip_mut(cid) {
                            c.voice = (v >= 0).then(|| VoiceClean { amount: v as f32 / 100.0, ..c.voice.unwrap_or_default() });
                        }
                    },
                    cx,
                )
            }, cx)))
            .when(m.is_some() && voice >= 0, |d| {
                d.child(self.chips("ed-podcast", &[("Natural", false), ("Podcast", true)], podcast, move |this, v, cx| {
                    this.change(
                        |s| {
                            if let Some(w) = s.clip_mut(cid).and_then(|c| c.voice.as_mut()) {
                                w.podcast = v;
                            }
                        },
                        cx,
                    )
                }, cx))
            })
            .when(m.is_some() && voice >= 0 && crate::isolation::supported(), |d| {
                d.child(self.chips("ed-isolate", &[("Voice Clarity", false), ("Voice isolation", true)], isolate, move |this, v, cx| {
                    this.change(
                        |s| {
                            if let Some(w) = s.clip_mut(cid).and_then(|c| c.voice.as_mut()) {
                                w.isolate = v;
                            }
                        },
                        cx,
                    )
                }, cx))
                .when(isolate && !crate::isolation::present(1), |d| {
                    d.child(line("Voice isolation's model for recordings isn't downloaded: Settings › Audio › Voice isolation."))
                })
            })
            .when(detachable, |d| {
                d.child(label("SOUND")).child(div().flex().child(
                    Button::new("ed-detach").label("Detach sound").icon(ui::icon("unlink")).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                        let mut made = None;
                        this.change(|s| made = s.detach_sound(cid), cx);
                        if made.is_some() {
                            this.pick_only(made);
                            this.note = Some("The sound is on an audio track of its own.".into());
                        }
                        cx.notify();
                    })),
                ))
            })
    }

    /// Fade in and out: the picture and the sound together.
    pub(super) fn fades_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let (cid, len) = (c.id, c.len_ms());
        // (in seconds, at most half the clip)
        let fade = move |this: &mut Self, out: bool, secs: f32, cx: &mut Context<Self>| {
            this.change(
                |s| {
                    if let Some(c) = s.clip_mut(cid) {
                        let f = if out { &mut c.fade_out_ms } else { &mut c.fade_in_ms };
                        *f = ((secs * 1000.0).max(0.0) as u64).min(len / 2);
                    }
                },
                cx,
            )
        };
        body.child(label_hint("FADES", "From and to black and silence: the picture and its sound together."))
            .child(self.stepper("ed-fin", "Fade in", c.fade_in_ms as f32 / 1000.0, " s", 0.04, 0.05, move |this, v, cx| fade(this, false, v, cx), cx))
            .child(self.stepper("ed-fout", "Fade out", c.fade_out_ms as f32 / 1000.0, " s", 0.04, 0.05, move |this, v, cx| fade(this, true, v, cx), cx))
    }

}

impl EditSession {
    /// For the screenshot hook: the first clip's sound detached, faded and keyed, a voice
    /// cleaned, and music (a file next to the workspace) under it.
    pub fn hook_sound(&mut self, cx: &mut Context<Self>) {
        let Some(first) = self.seq().and_then(|s| s.tracks.iter().find(|t| t.kind == TrackKind::Video)).and_then(|t| t.clips.first()).map(|c| c.id) else { return };
        let music = self.workspace.as_ref().and_then(|w| w.parent()).map(|d| d.join("ed-media").join("Music.wav")).and_then(|p| Media::from_file(&p).ok());
        let mut sound = None;
        self.change(
            |s| {
                sound = s.detach_sound(first);
                if let Some(c) = sound.and_then(|id| s.clip_mut(id)) {
                    c.fade_in_ms = 1_500;
                    c.fade_out_ms = 2_000;
                    c.voice = Some(VoiceClean { amount: 0.25, ..VoiceClean::default() });
                }
                if let Some(m) = music {
                    let id = s.add_media(m);
                    if let Some(c) = s.place(id, 2_000, None).and_then(|c| s.clip_mut(c)) {
                        c.volume_keys = vec![VolumeKey { at_ms: 2_000, volume: 1.0 }, VolumeKey { at_ms: 5_000, volume: 0.25 }, VolumeKey { at_ms: 12_000, volume: 0.25 }, VolumeKey { at_ms: 15_000, volume: 1.0 }];
                    }
                }
            },
            cx,
        );
        self.pick_only(sound);
        self.tab = InspectorTab::Audio;
        self.left = LeftTab::Audio;
        self.seek(3_000, cx);
    }
}
