//! Official sign-in (OAuth) to a platform, in the person's browser: the one flow behind Settings ›
//! Connections and the Add destination dialog, and what each sign-in under way, or just ended
//! without signing in, says.

use std::collections::HashMap;

use gpui_kit::*;

use crate::studio::Studio;

/// What a sign-in says while it runs, or why it didn't sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// Under way: what it asks the person to do now (Twitch's code to check).
    Waiting(String),
    /// Ended without signing in: the reason.
    Failed(String),
}

/// The sign-ins: one entity the window and the outputs panel both watch.
pub struct SignIns {
    studio: Entity<Studio>,
    notes: HashMap<&'static str, Note>,
}

/// The sign-in a platform uses (YouTube Shorts is YouTube's).
pub fn provider(platform: &str) -> &str {
    if platform == "youtube-shorts" { "youtube" } else { platform }
}

/// The signed-in account's name on `platform`'s sign-in, if any (kept: a Keychain read, asked
/// again after a sign-in changes).
pub fn account_name(platform: &str) -> Option<String> {
    crate::slow::ACCOUNT_NAME.get(&provider(platform).to_string())
}

impl SignIns {
    pub fn new(studio: Entity<Studio>) -> Self {
        Self { studio, notes: HashMap::new() }
    }

    pub fn note(&self, provider: &str) -> Option<&Note> {
        self.notes.get(provider)
    }

    /// A sign-in to `provider` is under way.
    pub fn busy(&self, provider: &str) -> bool {
        matches!(self.notes.get(provider), Some(Note::Waiting(_)))
    }

    /// Signs in to `provider` in the browser; the note says how it goes.
    pub fn start(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        if self.busy(provider) {
            return;
        }
        self.notes.insert(provider, Note::Waiting("Opening your browser…".into()));
        cx.notify();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        type Outcome = std::sync::Arc<std::sync::Mutex<Option<Result<String, String>>>>;
        let done: Outcome = Default::default();
        let out = done.clone();
        std::thread::spawn(move || {
            let tx = std::sync::Mutex::new(tx);
            let r = lightair_live::oauth::sign_in(
                provider,
                Box::new(move |m| {
                    let _ = tx.lock().map(|t| t.send(m.to_string()));
                }),
            );
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        });
        // what the sign-in asks for (Twitch's code) while it waits, then how it ended
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                while let Ok(m) = rx.try_recv() {
                    let _ = this.update(cx, |this, cx| {
                        this.notes.insert(provider, Note::Waiting(m));
                        cx.notify();
                    });
                }
                let finished = done.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(result) = finished {
                    let _ = this.update(cx, |this, cx| {
                        match result {
                            Ok(_) => this.notes.remove(provider),
                            Err(e) => this.notes.insert(provider, Note::Failed(e)),
                        };
                        this.changed(cx);
                    });
                    break;
                }
            }
        })
        .detach();
    }

    pub fn sign_out(&mut self, provider: &str, cx: &mut Context<Self>) {
        lightair_live::oauth::forget(provider);
        self.notes.remove(provider);
        self.changed(cx);
    }

    /// Someone signed in or out: outputs with no chat channel read this account's now.
    fn changed(&mut self, cx: &mut Context<Self>) {
        crate::platforms::forget_own_chat_channels();
        crate::slow::ACCOUNT_NAME.forget();
        self.studio.update(cx, |s, _| s.sync_chat());
        cx.notify();
    }
}

/// Why a sign-in failed, as a sentence ("the sign-in was cancelled" → "The sign-in was cancelled").
pub fn reason(e: &str) -> String {
    let mut c = e.trim().chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Twitch's "Check that Twitch shows the code ABCD-EFGH, then Authorize": the code in it.
pub fn code_in(note: &str) -> Option<&str> {
    let rest = note.split_once("the code ")?.1;
    Some(rest.split([',', ' ']).next()?).filter(|c| !c.is_empty())
}
