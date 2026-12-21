//! What this Mac keeps about guests: the people invited before (so the invite sheet offers them
//! first and their own link is the same every episode), and Settings › Guests. Both are small
//! files in Lightair's data folder, read once and kept in memory (never read while drawing);
//! secrets (each person's link, the relay's and the storage's keys, the Cloudflare token) are in
//! the Keychain (`crate::secrets::guest_secret`), never here.

use std::cell::RefCell;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Where invites' links point and how guests' calls are set up. **The default is here**: invites
/// stay on this network until lightair.app's Worker is deployed; then make it
/// [`Signalling::LightairApp`] (one line), and every Mac that hasn't chosen follows.
pub const DEFAULT_SIGNALLING: Signalling = Signalling::SameNetwork;

/// Join page and signalling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Signalling {
    /// lightair.app's join page; the call's setup through its Worker.
    LightairApp,
    /// This Mac serves the page; guests on this network (or through a forwarded port).
    SameNetwork,
}

/// Where guests' recordings go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dest {
    Mac,
    R2,
}

/// Settings › Guests (this Mac's).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None`: [`DEFAULT_SIGNALLING`].
    pub signalling: Option<Signalling>,
    /// The relay is Cloudflare's (its key in the Keychain); else none.
    pub relay: bool,
    /// Where recordings go; `None`: the storage while it's connected, else this Mac.
    pub recordings: Option<Dest>,
    /// New invites hide this Mac's address (needs a relay).
    pub hide_address: bool,
    /// The Cloudflare account connected (its id) and the bucket made there, for showing.
    pub account: Option<String>,
    pub bucket: Option<String>,
    /// The storage is connected (its keys in the Keychain).
    pub storage: bool,
}

impl Settings {
    pub fn signalling(&self) -> Signalling {
        self.signalling.unwrap_or(DEFAULT_SIGNALLING)
    }

    /// Where recordings go now.
    pub fn dest(&self) -> Dest {
        match (self.recordings, self.storage) {
            (_, false) => Dest::Mac,
            (Some(d), true) => d,
            (None, true) => Dest::R2,
        }
    }
}

/// Someone invited before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    /// Their id: the Guest source first made for them.
    pub id: String,
    pub name: String,
    pub preset: String,
    /// When they were last on a show (ms since the epoch).
    pub last_ms: Option<i64>,
}

fn dir() -> PathBuf {
    lightair_platform::paths::data_dir().join("guests")
}

fn read<T: for<'de> Deserialize<'de> + Default>(file: &str) -> T {
    std::fs::read(dir().join(file)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written on a thread of its own (the disk is never touched while drawing or clicking).
fn write<T: Serialize>(file: &'static str, value: &T) {
    let Ok(bytes) = serde_json::to_vec_pretty(value) else { return };
    std::thread::spawn(move || {
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let tmp = d.join(format!("{file}.tmp"));
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(tmp, d.join(file));
        }
    });
}

thread_local! {
    static SETTINGS: RefCell<Option<Settings>> = const { RefCell::new(None) };
    static PEOPLE: RefCell<Option<Vec<Person>>> = const { RefCell::new(None) };
}

/// Reads both files (once, when the guests' side starts: not while drawing).
pub fn load() {
    SETTINGS.with_borrow_mut(|s| {
        if s.is_none() {
            *s = Some(read("settings.json"));
        }
    });
    PEOPLE.with_borrow_mut(|p| {
        if p.is_none() {
            *p = Some(read("people.json"));
        }
    });
}

pub fn settings() -> Settings {
    SETTINGS.with_borrow(|s| s.clone().unwrap_or_default())
}

pub fn set_settings(f: impl FnOnce(&mut Settings)) {
    let new = SETTINGS.with_borrow_mut(|s| {
        let s = s.get_or_insert_with(Settings::default);
        f(s);
        s.clone()
    });
    write("settings.json", &new);
}

/// People invited before, the most recent first.
pub fn people() -> Vec<Person> {
    let mut list = PEOPLE.with_borrow(|p| p.clone().unwrap_or_default());
    list.sort_by_key(|p| std::cmp::Reverse(p.last_ms.unwrap_or(0)));
    list
}

pub fn person(id: &str) -> Option<Person> {
    PEOPLE.with_borrow(|p| p.as_ref().and_then(|p| p.iter().find(|x| x.id == id).cloned()))
}

/// Adds or changes someone (by id).
pub fn keep(person: Person) {
    let list = PEOPLE.with_borrow_mut(|p| {
        let list = p.get_or_insert_with(Vec::new);
        match list.iter_mut().find(|x| x.id == person.id) {
            Some(x) if *x == person => return None,
            Some(x) => *x = person,
            None => list.push(person),
        }
        Some(list.clone())
    });
    if let Some(list) = list {
        write("people.json", &list);
    }
}

/// The Keychain's name for a person's own link.
pub fn link_secret(person: &str) -> String {
    format!("link-{person}")
}
