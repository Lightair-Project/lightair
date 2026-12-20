//! The app's words in the person's language (docs/plans/localisation.md).
//!
//! Messages are Fluent (`.ftl`) files under `crates/lightair-app/locales/<language>/`, built into
//! the app ([`RESOURCES`]). English (`en`) is the source of truth: every message exists there
//! first, and a message missing from the chosen language falls back to it. `cargo xtask
//! l10n-check` checks that every key the code uses exists in `en`, and that the other languages
//! use only the placeholders `en` gives them.
//!
//! Use [`t!`] where the words are drawn, never when a view is made: a language switch
//! ([`crate::shell::app_menu::set_language`]) redraws every window and remakes the menus, and only
//! words looked up while drawing follow it. Anything that keeps words between draws can compare
//! [`generation`].
//!
//! ```ignore
//! t!("help-copy-system-info")
//! t!("files-dropped", count = 3, folder = name.as_str())
//! t!("record-button.tooltip") // a message's attribute
//! ```

mod format;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub use fluent_bundle::FluentArgs as Args;
use fluent_bundle::FluentResource;
use fluent_bundle::concurrent::FluentBundle;
#[allow(unused_imports)]
pub use format::{date, date_time, decimal, duration, integer, time};
use unic_langid::LanguageIdentifier;

/// Every language built in, with its message files (`cargo xtask l10n-check` checks that every
/// file under `locales/` is listed here).
const RESOURCES: &[(&str, &[&str])] =
    &[("en", &[include_str!("../../locales/en/app.ftl")]), ("id", &[include_str!("../../locales/id/app.ftl")])];

/// The language every message is written in first, and the last fallback.
pub const SOURCE: &str = "en";

/// Languages written right to left (their base direction).
const RIGHT_TO_LEFT: &[&str] = &["ar", "fa", "he", "ur"];

/// The language in use: its bundles in fallback order (the chosen language first, English last)
/// and the locale numbers and dates are written for.
struct Active {
    chain: Vec<FluentBundle<FluentResource>>,
    language: LanguageIdentifier,
    /// The person's own locale for the language chosen ("en-GB", "pt-BR"): numbers and dates
    /// follow its region.
    locale: String,
}

static ACTIVE: RwLock<Option<Arc<Active>>> = RwLock::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// A message in the language in use, `args` filling its placeholders. A message missing in that
/// language comes from English; one missing everywhere shows its key.
pub fn text(key: &str, args: Option<&Args>) -> String {
    let active = active();
    let (id, attribute) = key.split_once('.').map_or((key, None), |(m, a)| (m, Some(a)));
    for bundle in &active.chain {
        let Some(message) = bundle.get_message(id) else { continue };
        let pattern = match attribute {
            Some(a) => message.get_attribute(a).map(|a| a.value()),
            None => message.value(),
        };
        let Some(pattern) = pattern else { continue };
        let mut errors = Vec::new();
        let text = bundle.format_pattern(pattern, args, &mut errors).into_owned();
        if !errors.is_empty() {
            tracing::debug!(key, ?errors, "a message's placeholders didn't resolve");
        }
        return text;
    }
    tracing::debug!(key, "no such message");
    key.to_string()
}

/// A message in the language in use: `t!("key")`, or `t!("key", name = value, …)` to fill its
/// `{ $name }` placeholders (numbers are written as the language writes them; a number also
/// picks the plural form). The key must be a literal, so `cargo xtask l10n-check` can find it.
macro_rules! t {
    ($key:literal) => {
        $crate::l10n::text($key, None)
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = $crate::l10n::Args::new();
        $(args.set(stringify!($name), $value);)+
        $crate::l10n::text($key, Some(&args))
    }};
}
#[allow(unused_imports)]
pub(crate) use t;

/// Chooses the language: "system" (or empty) for the system's preferred languages in order,
/// else a language tag ("id", "pt-BR"). The closest language built in is used, English when
/// none matches. Returns the language now in use. Windows already drawn keep their words until
/// they draw again (`crate::shell::app_menu::set_language` redraws them).
pub fn set_language(choice: &str) -> String {
    let requested: Vec<String> = if choice.is_empty() || choice == "system" {
        sys_locale::get_locales().collect()
    } else {
        vec![choice.to_string()]
    };
    let requested: Vec<LanguageIdentifier> =
        requested.iter().filter_map(|l| l.replace('_', "-").parse::<LanguageIdentifier>().ok()).collect();
    let available: Vec<LanguageIdentifier> = RESOURCES.iter().filter_map(|(l, _)| l.parse().ok()).collect();
    let source: LanguageIdentifier = SOURCE.parse().expect("the source language's tag");
    let mut chosen: Vec<LanguageIdentifier> = fluent_langneg::negotiate_languages(
        &requested,
        &available,
        Some(&source),
        fluent_langneg::NegotiationStrategy::Filtering,
    )
    .into_iter()
    .cloned()
    .collect();
    if !chosen.contains(&source) {
        chosen.push(source.clone());
    }
    let language = chosen.first().cloned().unwrap_or(source);
    // the person's own tag for it when they asked for one ("en-GB" for English), for numbers and
    // dates; else the language in their first one's region (English in France: "en-FR")
    let locale = requested
        .iter()
        .find(|r| r.language == language.language && (language.script.is_none() || r.script == language.script))
        .cloned()
        .unwrap_or_else(|| {
            let mut l = language.clone();
            l.region = requested.first().and_then(|r| r.region);
            l
        })
        .to_string();
    let chain = chosen.iter().map(bundle).collect();
    let active = Active { chain, language: language.clone(), locale };
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(active));
    GENERATION.fetch_add(1, Ordering::Relaxed);
    // the UI kit's own few words (its date picker, pagination, …), in the languages it has
    let kit = match language.to_string().as_str() {
        "zh-Hans" => "zh-CN".to_string(),
        "zh-Hant" => "zh-TW".to_string(),
        tag => tag.to_string(),
    };
    gpui_kit::component::set_locale(&kit);
    tracing::info!(%language, choice, "language");
    language.to_string()
}

/// The language in use ("en", "id", "pt-BR").
#[allow(dead_code)]
pub fn language() -> String {
    active().language.to_string()
}

/// Whether the language in use is written right to left (docs/plans/localisation.md, "Right to
/// left": what the UI still lacks for it).
#[allow(dead_code)]
pub fn right_to_left() -> bool {
    RIGHT_TO_LEFT.contains(&active().language.language.as_str())
}

/// Counts language switches: words kept between draws are stale when it has moved.
#[allow(dead_code)]
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The languages built in, by tag.
#[allow(dead_code)]
pub fn languages() -> impl Iterator<Item = &'static str> {
    RESOURCES.iter().map(|(l, _)| *l)
}

/// The locale numbers and dates are written for.
fn locale() -> String {
    active().locale.clone()
}

fn active() -> Arc<Active> {
    if let Some(a) = ACTIVE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return a.clone();
    }
    set_language("system");
    ACTIVE.read().unwrap_or_else(|e| e.into_inner()).clone().expect("a language was just set")
}

/// A language's messages, ready to format.
fn bundle(language: &LanguageIdentifier) -> FluentBundle<FluentResource> {
    let mut bundle = FluentBundle::new_concurrent(vec![language.clone()]);
    // a placeholder's text kept apart from its sentence's direction (FSI … PDI): only where the
    // sentence runs right to left; elsewhere the marks would only cost
    bundle.set_use_isolating(RIGHT_TO_LEFT.contains(&language.language.as_str()));
    bundle.set_formatter(Some(format::fluent_value));
    let tag = language.to_string();
    for source in RESOURCES.iter().filter(|(l, _)| *l == tag).flat_map(|(_, files)| files.iter()) {
        let resource = FluentResource::try_new(source.to_string()).unwrap_or_else(|(partial, errors)| {
            tracing::warn!(language = %tag, ?errors, "a message file didn't parse whole");
            partial
        });
        if let Err(errors) = bundle.add_resource(resource) {
            tracing::warn!(language = %tag, ?errors, "a message is written twice");
        }
    }
    bundle
}
