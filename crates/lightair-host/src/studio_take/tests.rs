//! What a raw recording keeps of effects, beside its files: their looks, never their secrets.

use lightair_model::{Effect, Source, Track};
use serde_json::{Value, json};

fn effect(kind: &str) -> Effect {
    let settings = json!({"amount": 0.5, "key": 7, "apiToken": "SECRET-token",
                          "image": "https://user:SECRET-login@example.com/SECRET-path?SECRET-query"});
    serde_json::from_value(json!({"id": lightair_model::Id::new(), "name": "Fx", "kind": kind, "enabled": true,
                                  "settings": settings}))
    .unwrap()
}

fn assert_kept(effects: &Value) {
    assert_eq!(
        effects[0]["settings"],
        json!({"amount": 0.5, "key": 7, "apiToken": "", "image": "https://example.com"})
    );
}

#[test]
fn a_sources_effects_are_kept_without_their_secrets() {
    let mut s = Source::new("Cam", lightair_model::kinds::CAMERA, json!({}));
    s.effects = vec![effect("fx.tint")];
    assert_kept(&super::effects_of(&s));
}

#[test]
fn a_strips_effects_are_kept_without_their_secrets() {
    let mut t = Track::new("Mic", lightair_model::Id::new());
    t.effects = vec![effect("audio.gain")];
    assert_kept(&crate::host::strip_settings(&t)["effects"]);
}
