//! Fixing a misspoken word (docs/plans/editor-connections.md, 5): in the Transcript panel a
//! double-click retypes a word; once the project may make a voice from its owner's recordings
//! (asked once), the speaker's own voice (made from their words in the medium, ElevenLabs'
//! `voices/add`, kept with the medium) says the new word, and it takes the old word's place in one
//! step to undo: the clip is cut around the old word, that piece muted (its sound is kept), and the
//! new word placed there on a free sound track, marked "✎ “old” → “new”". Only a speaker marked as
//! the person themselves (the speaker chip's menu) can be changed.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::Media;
use lightair_render::speech::Speakers;
use serde_json::json;

use super::connections::{Ask, Event};
use super::{Done, EditSession};

/// The medium's own voice for its owner, once made (its ElevenLabs id).
const MY_VOICE: &str = "my_voice";

/// A word being retyped: its clip, its medium, its place in the medium's words, the field.
#[derive(Default)]
pub(super) struct FixUi {
    pub(super) editing: Option<(Id, Id, usize, Entity<InputState>)>,
    _subs: Vec<Subscription>,
}

/// A fix made: the new word's medium, and the voice that said it.
pub(super) struct Fixed {
    clip: Id,
    media: Id,
    word: usize,
    said: Media,
    voice: String,
}

impl EditSession {
    /// A word double-clicked in the Transcript panel: its field.
    pub(super) fn start_fix(&mut self, clip: Id, media: Id, word: usize, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.medium(media).and_then(|m| m.transcript.as_ref()).and_then(|t| t.words.get(word)).map(|w| w.text.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| {
            s.set_value(old, window, cx);
            s.focus(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_string();
                this.conn.fix.editing = None;
                this.fix_entered(clip, media, word, text, cx);
            }
            InputEvent::Blur => {
                this.conn.fix.editing = None;
                cx.notify();
            }
            _ => {}
        });
        self.conn.fix._subs = vec![sub];
        self.conn.fix.editing = Some((clip, media, word, input));
        cx.notify();
    }

    /// The field being shown for this word, if it is.
    pub(super) fn fix_field(&self, clip: Id, word: usize) -> Option<Entity<InputState>> {
        self.conn.fix.editing.as_ref().filter(|(c, _, w, _)| *c == clip && *w == word).map(|e| e.3.clone())
    }

    /// A retyped word: changed when its speaker is the person themselves (asked first).
    pub(super) fn fix_entered(&mut self, clip: Id, media: Id, word: usize, text: String, cx: &mut Context<Self>) {
        let Some(m) = self.medium(media).cloned() else { return };
        let old = m.transcript.as_ref().and_then(|t| t.words.get(word)).map(|w| w.text.clone()).unwrap_or_default();
        if text.is_empty() || text == old {
            cx.notify();
            return;
        }
        let mine = Speakers::of(&m).is_some_and(|s| s.of_word.get(word).is_some_and(|sp| s.me.contains(sp)));
        if !mine {
            self.note = Some("Only your own voice can say a changed word: mark the speaker as you in its chip’s menu (a service that tells speakers apart transcribes them).".into());
            cx.notify();
            return;
        }
        self.send_or_ask(Ask::FixWord { clip, media: Box::new(m), word, text }, cx);
    }

    /// The consent card's words for making a voice.
    pub(super) fn fix_consent(&self, media: &Media) -> (String, String) {
        let made = media.extra.contains_key(MY_VOICE);
        (
            "Make a voice from your own recordings?".into(),
            if made {
                "The changed words are sent to ElevenLabs to be said in your voice. The clip keeps a mark that its words were changed; the original sound stays. Asked once per project.".into()
            } else {
                "Up to two minutes of your own speech in this recording is sent to ElevenLabs to make a voice of yours, then each changed word to be said in it. The clip keeps a mark that its words were changed; the original sound stays. Asked once per project.".into()
            },
        )
    }

    /// Says the new word in the speaker's own voice (made first, once), on a thread.
    pub(super) fn run_fix(&mut self, clip: Id, m: Media, word: usize, text: String, cx: &mut Context<Self>) {
        let folder = self.studio.read(cx).recording_folder();
        let tx = self.tx.clone();
        self.note = Some(format!("Saying “{text}” in your voice…").into());
        std::thread::spawn(move || {
            let r = (|| {
                let key = super::connections::key("elevenlabs").ok_or("no ElevenLabs key: add one in Settings › Connections")?;
                let base = super::connections::service_base("elevenlabs");
                let voice = match m.extra.get(MY_VOICE).and_then(|v| v.as_str()) {
                    Some(v) => v.to_string(),
                    None => lightair_voice::eleven::clone_voice(&base, &key, &format!("Lightair · {}", m.name), &samples(&m, word)?)?,
                };
                let pcm = lightair_voice::eleven::say(&base, &key, &voice, &text)?;
                if pcm.is_empty() {
                    return Err("the voice made no sound".to_string());
                }
                let old = m.transcript.as_ref().and_then(|t| t.words.get(word)).map(|w| w.text.clone()).unwrap_or_default();
                std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                let path = folder.join(format!("{}.wav", lightair_model::file_safe(&format!("Changed word {} {}", text, chrono::Local::now().format("%H.%M.%S")))));
                std::fs::write(&path, lightair_voice::write_wav(&pcm, 24_000)).map_err(|e| e.to_string())?;
                let mut said = Media::from_file(&path).map_err(|e| e.to_string())?;
                said.name = format!("✎ “{old}” → “{text}”");
                said.extra.insert("changed_word".into(), json!({"from": old, "to": text, "media": m.id, "word": word}));
                Ok(Box::new(Fixed { clip, media: m.id, word, said, voice }))
            })();
            let _ = tx.send(Done::Connect(Event::Fixed(r)));
        });
        cx.notify();
    }

    /// The new word in the old one's place, in one step: the clip cut around the old word, that
    /// piece muted, the new word placed there (fitted to the gap when it's a little longer).
    pub(super) fn take_fixed(&mut self, r: Result<Box<Fixed>, String>, cx: &mut Context<Self>) {
        let f = match r {
            Ok(f) => f,
            Err(e) => {
                self.note = Some(format!("The word couldn't be changed: {e}").into());
                cx.notify();
                return;
            }
        };
        let Some(c) = self.seq().and_then(|s| s.clip(f.clip)).cloned() else { return };
        let Some(w) = self.medium(f.media).and_then(|m| m.transcript.as_ref()).and_then(|t| t.words.get(f.word)).cloned() else { return };
        let at = |s: u64| c.start_ms + c.rel_of(s.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64;
        let (a, b) = (at(w.start_ms), at(w.end_ms));
        if b <= a {
            return;
        }
        let Fixed { said, voice, media, .. } = *f;
        let len = said.duration_ms.max(1);
        self.change(
            |s| {
                if let Some(m) = s.media_mut(media) {
                    m.extra.insert(MY_VOICE.into(), json!(voice));
                }
                // the old word's piece of the clip, muted (kept: undo or unmute brings it back)
                let mid = if a > c.start_ms { s.split(c.id, a) } else { Some(c.id) };
                if let Some(mid) = mid {
                    let _ = s.split(mid, b);
                    if let Some(piece) = s.tracks.iter_mut().flat_map(|t| t.clips.iter_mut()).find(|x| x.id == mid) {
                        piece.muted = true;
                    }
                }
                // the new word where it was
                let id = s.add_media(said);
                if let Some(new) = s.place(id, a, None)
                    && let Some(cl) = s.tracks.iter_mut().flat_map(|t| t.clips.iter_mut()).find(|x| x.id == new)
                {
                    let gap = b - a;
                    if len > gap && len * 10 <= gap * 14 {
                        cl.speed = len as f32 / gap as f32;
                    }
                }
            },
            cx,
        );
        self.note = Some("Word changed: the clip keeps a ✎ mark, and its old sound is muted beneath.".into());
        cx.notify();
    }

    /// The mark on a clip whose words were changed ("✎ 1 word changed", after its name; a click
    /// goes to the first): each change belongs to the longer of the original's pieces beside its
    /// muted word.
    pub(super) fn words_changed_chip(&self, c: &lightair_render::sequence::Clip, cx: &mut Context<Self>) -> Option<AnyElement> {
        if c.muted || c.content.is_some() {
            return None;
        }
        let seq = self.seq()?;
        let track = seq.tracks.iter().find(|t| t.clips.iter().any(|x| x.id == c.id))?;
        let of_m = |x: &&lightair_render::sequence::Clip| x.media == c.media && x.content.is_none();
        // where each of this medium's words was changed (the new word's place)
        let mut at: Vec<u64> = seq
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|x| {
                self.medium(x.media)
                    .and_then(|m| m.extra.get("changed_word"))
                    .is_some_and(|w| serde_json::from_value::<Id>(w["media"].clone()).ok() == Some(c.media))
            })
            .map(|x| x.start_ms)
            .filter(|t| {
                // the muted piece there, and whose it is
                let Some(piece) = track.clips.iter().filter(of_m).find(|x| x.muted && x.start_ms == *t) else { return false };
                let before = track.clips.iter().filter(of_m).find(|x| !x.muted && x.end_ms() == piece.start_ms);
                let after = track.clips.iter().filter(of_m).find(|x| !x.muted && x.start_ms == piece.end_ms());
                // (the longer, where the mark has room)
                [before, after].into_iter().flatten().max_by_key(|o| o.len_ms()).is_some_and(|o| o.id == c.id)
            })
            .collect();
        if at.is_empty() {
            return None;
        }
        at.sort_unstable();
        let (n, first) = (at.len(), at[0]);
        Some(
            div()
                .id(SharedString::from(format!("ed-words-changed-{}", c.id)))
                .flex()
                .flex_none()
                .items_center()
                .px(px(6.))
                .rounded(px(4.))
                .bg(rgb(0x1E2E4A))
                .text_size(px(11.))
                .text_color(rgb(0xF0F0F2))
                .whitespace_nowrap()
                .cursor_pointer()
                .child(if n == 1 { "✎ 1 word changed".to_string() } else { format!("✎ {n} words changed") })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.seek(first, cx)))
                .into_any_element(),
        )
    }

    /// The speaker chip's menu: whether the speaker is the person themselves.
    pub(super) fn set_me(&mut self, media: Id, speaker: u8, me: bool, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(m) = s.media.iter_mut().find(|m| m.id == media)
                    && let Some(mut sp) = Speakers::of(m)
                {
                    sp.me.retain(|x| *x != speaker);
                    if me {
                        sp.me.push(speaker);
                    }
                    Speakers::set(m, Some(sp));
                }
            },
            cx,
        );
    }

    /// For the check driver: `me <n>` marks the first transcribed medium's speaker n as the
    /// person; `word <clip> <n> <text>` retypes its nth word.
    pub fn check_fix(&mut self, what: &str, cx: &mut Context<Self>) {
        let parts: Vec<&str> = what.splitn(4, ' ').collect();
        match parts.as_slice() {
            ["me", n] => {
                let media = self.project.as_ref().and_then(|p| p.media.iter().find(|m| Speakers::of(m).is_some()).map(|m| m.id));
                if let (Some(m), Ok(n)) = (media, n.parse()) {
                    self.set_me(m, n, true, cx);
                }
            }
            ["word", clip, n, text] => {
                let clip: Option<Id> = serde_json::from_value(json!(clip)).ok();
                let c = clip.and_then(|c| self.seq().and_then(|s| s.clip(c)).cloned());
                if let (Some(c), Ok(n)) = (c, n.parse()) {
                    self.fix_entered(c.id, c.media, n, text.to_string(), cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

/// Up to two minutes of the speaker's own words in `m` (the speaker of word `word`), as WAVs of
/// at most 40 s each: what their voice is made from.
fn samples(m: &Media, word: usize) -> Result<Vec<Vec<u8>>, String> {
    let sp = Speakers::of(m).ok_or("no speakers")?;
    let who = *sp.of_word.get(word).ok_or("no such word")?;
    let t = m.transcript.as_ref().ok_or("no transcript")?;
    // their stretches of speech (words under half a second apart joined)
    let mut spans: Vec<(u64, u64)> = Vec::new();
    for (i, w) in t.words.iter().enumerate() {
        if sp.of_word.get(i) != Some(&who) {
            continue;
        }
        match spans.last_mut() {
            Some(last) if w.start_ms <= last.1 + 500 => last.1 = w.end_ms,
            _ => spans.push((w.start_ms, w.end_ms)),
        }
    }
    let files = if m.audio.is_empty() { vec![m.path.clone()] } else { m.audio.clone() };
    let pcm = super::connections::mono_at(&files, 24_000)?;
    let ms = |t: u64| (t as usize * 24).min(pcm.len());
    let mut out: Vec<Vec<i16>> = vec![Vec::new()];
    let mut total = 0usize;
    for (a, b) in spans {
        let piece = &pcm[ms(a)..ms(b)];
        if out.last().is_some_and(|l| l.len() + piece.len() > 40 * 24_000) {
            out.push(Vec::new());
        }
        if let Some(l) = out.last_mut() {
            l.extend_from_slice(piece);
        }
        total += piece.len();
        if total >= 120 * 24_000 {
            break;
        }
    }
    out.retain(|s| !s.is_empty());
    if out.is_empty() {
        return Err("none of their speech could be read".into());
    }
    Ok(out.into_iter().map(|s| lightair_voice::write_wav(&s, 24_000)).collect())
}
