//! A medium's speech transcribed on the computer (on a thread), kept in the project. The
//! Transcript panel (editor/transcript_panel) shows and cuts it.

use super::*;
use lightair_render::speech;

impl EditSession {
    /// Transcribes a medium's sound (on a thread).
    pub(super) fn transcribe_medium(&mut self, media: &Media, cx: &mut Context<Self>) {
        self.transcribe(media, cx);
    }

    /// Transcribes a medium's sound (on a thread).
    fn transcribe(&mut self, media: &Media, cx: &mut Context<Self>) {
        if self.transcribing.is_some() {
            return;
        }
        // with a service: asked once per project before its sound goes (editor/connections)
        let engine = self.transcribe_engine();
        if engine != "local" {
            self.send_or_ask(super::connections::Ask::Transcribe { engine, media: Box::new(media.clone()) }, cx);
            return;
        }
        let files = if media.audio.is_empty() { vec![media.path.clone()] } else { media.audio.clone() };
        let (id, tx) = (media.id, self.tx.clone());
        self.transcribing = Some(id);
        self.note = Some(format!("Listening to “{}”…", media.name).into());
        std::thread::spawn(move || {
            let r = speech::transcribe(&files, &looks::model()).map_err(|e| e.to_string());
            let _ = tx.send(Done::Transcript(id, r));
        });
        cx.notify();
    }

    pub(super) fn take_transcript(&mut self, media: Id, r: Result<speech::Transcript, String>, cx: &mut Context<Self>) {
        self.transcribing = None;
        match r {
            Ok(t) => {
                let n = t.words.len();
                // (heard on this computer: no speakers told apart)
                self.change(
                    |s| {
                        if let Some(m) = s.media.iter_mut().find(|m| m.id == media) {
                            m.transcript = Some(t);
                            speech::Speakers::set(m, None);
                        }
                    },
                    cx,
                );
                self.note = Some(format!("{n} words heard").into());
            }
            Err(e) => self.note = Some(format!("It couldn't be transcribed: {e}").into()),
        }
        cx.notify();
    }
}
