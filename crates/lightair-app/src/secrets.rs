//! Secrets live in the OS credential store, never in workspace files
//! (docs/14-data-persistence-settings.md, "Security of stored data").

use lightair_model::Id;

const SERVICE: &str = "Lightair stream key";

fn entry(destination: Id) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, &destination.to_string()).ok()
}

/// Whether this copy takes test hooks: environment variables that drive it (`LIGHTAIR_OPEN`, the
/// check driver), fake what it shows or loosen a check. Development builds, tests and
/// `cargo xtask bundle` do (the `test-hooks` feature, on by default); the shipped app, built
/// without it, ignores them all.
pub(crate) const fn test_hooks() -> bool {
    cfg!(feature = "test-hooks")
}

/// A test hook's variable: its value in a copy that takes test hooks, never in the shipped app.
pub(crate) fn hook_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|_| test_hooks())
}

/// The launch hook (`LIGHTAIR_OPEN`: a screenshot, a check script, a dialog opened), if this copy
/// takes test hooks and was started with one.
pub(crate) fn open_hook() -> Option<String> {
    hook_var("LIGHTAIR_OPEN")
}

/// `LIGHTAIR_NO_KEYCHAIN=1`, for runs nobody is watching (the benchmark, unattended checks): the
/// app reads and writes nothing in the Keychain, so it never asks for it. Saved secrets act as
/// absent; stream keys given during the run (the go-live hook's `LIGHTAIR_TEST_KEY`) are held in
/// memory until it ends, never written; the remote API's password is `LIGHTAIR_REMOTE_PASSWORD`
/// (else one made for this run). Debug builds' phone pairing (`LIGHTAIR_DEV_PAIRING`) does the same.
/// Test hooks, so never in the shipped app.
pub fn keychain_off() -> bool {
    dev_pairing() || hook_var("LIGHTAIR_NO_KEYCHAIN").is_some_and(|v| v == "1")
}

/// Stream keys given while the Keychain is off: this run's only.
static RUN_KEYS: std::sync::Mutex<Vec<(Id, String)>> = std::sync::Mutex::new(Vec::new());

fn run_keys() -> std::sync::MutexGuard<'static, Vec<(Id, String)>> {
    RUN_KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_stream_key(destination: Id, key: &str) -> Result<(), String> {
    if keychain_off() {
        let mut keys = run_keys();
        keys.retain(|(d, _)| *d != destination);
        keys.push((destination, key.to_string()));
        return Ok(());
    }
    entry(destination).ok_or("credential store unavailable")?.set_password(key).map_err(|e| e.to_string())
}

pub fn stream_key(destination: Id) -> Option<String> {
    if keychain_off() {
        return run_keys().iter().find(|(d, _)| *d == destination).map(|(_, k)| k.clone());
    }
    entry(destination)?.get_password().ok()
}

pub fn delete_stream_key(destination: Id) {
    delete_extras(destination);
    if keychain_off() {
        run_keys().retain(|(d, _)| *d != destination);
        return;
    }
    if let Some(e) = entry(destination) {
        let _ = e.delete_credential();
    }
}

/// A destination's other secrets, kept beside its stream key: its backup stream's key
/// (`backup`) and an SRT listener's passphrase (`srt`).
fn extra_entry(destination: Id, kind: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("{destination}-{kind}")).ok()
}

static RUN_EXTRA: std::sync::Mutex<Vec<(Id, &'static str, String)>> = std::sync::Mutex::new(Vec::new());

fn set_extra(destination: Id, kind: &'static str, value: &str) -> Result<(), String> {
    if keychain_off() {
        let mut all = RUN_EXTRA.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(d, k, _)| !(*d == destination && *k == kind));
        all.push((destination, kind, value.to_string()));
        return Ok(());
    }
    extra_entry(destination, kind).ok_or("credential store unavailable")?.set_password(value).map_err(|e| e.to_string())
}

fn get_extra(destination: Id, kind: &'static str) -> Option<String> {
    if keychain_off() {
        let all = RUN_EXTRA.lock().unwrap_or_else(|e| e.into_inner());
        return all.iter().find(|(d, k, _)| *d == destination && *k == kind).map(|(_, _, v)| v.clone());
    }
    extra_entry(destination, kind)?.get_password().ok()
}

fn delete_extra(destination: Id, kind: &'static str) {
    if keychain_off() {
        RUN_EXTRA.lock().unwrap_or_else(|e| e.into_inner()).retain(|(d, k, _)| !(*d == destination && *k == kind));
        return;
    }
    if let Some(e) = extra_entry(destination, kind) {
        let _ = e.delete_credential();
    }
}

/// A destination's backup stream key (none saved: the main key is used).
pub fn backup_key(destination: Id) -> Option<String> {
    get_extra(destination, "backup").filter(|k| !k.is_empty())
}

pub fn set_backup_key(destination: Id, key: &str) -> Result<(), String> {
    set_extra(destination, "backup", key)
}

/// An SRT listener destination's passphrase (none: open to any player).
pub fn srt_passphrase(destination: Id) -> Option<String> {
    get_extra(destination, "srt").filter(|k| !k.is_empty())
}

pub fn set_srt_passphrase(destination: Id, passphrase: &str) -> Result<(), String> {
    set_extra(destination, "srt", passphrase)
}

/// A removed destination's extra secrets go with its key.
pub fn delete_extras(destination: Id) {
    delete_extra(destination, "backup");
    delete_extra(destination, "srt");
}

const REMOTE: &str = "Lightair remote API";

fn remote_entry() -> Option<keyring::Entry> {
    keyring::Entry::new(REMOTE, "password").ok()
}

/// Debug builds only, with `LIGHTAIR_DEV_PAIRING=1`: phones pair with no one at the computer
/// (a simulator testing the round trip), and nothing is read from the Keychain (an unsigned
/// debug build can't read the signed app's items without asking). Release builds never do.
pub fn dev_pairing() -> bool {
    cfg!(debug_assertions) && std::env::var("LIGHTAIR_DEV_PAIRING").is_ok_and(|v| v == "1")
}

/// The remote API's password while the Keychain is off: `LIGHTAIR_REMOTE_PASSWORD`, else one made
/// for this run.
fn dev_password() -> String {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| hook_var("LIGHTAIR_REMOTE_PASSWORD").unwrap_or_else(lightair_remote::new_password)).clone()
}

/// The remote API's password, made (and saved) the first time it's asked for.
pub fn remote_password() -> Option<String> {
    if keychain_off() {
        return Some(dev_password());
    }
    let entry = remote_entry()?;
    if let Ok(p) = entry.get_password() {
        return Some(p);
    }
    let p = lightair_remote::new_password();
    entry.set_password(&p).ok()?;
    Some(p)
}

/// The remote API's password, read on a thread of its own as the app starts (while the engine
/// starts), so the API answers as soon as the window is up rather than a credential read later.
static EARLY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

pub fn read_remote_password_early() {
    let _ = std::thread::Builder::new().name("lightair-secrets".into()).spawn(|| {
        let _ = EARLY.set(remote_password());
    });
}

/// What the early read found, once it has (`None`: not yet).
pub fn early_remote_password() -> Option<Option<String>> {
    EARLY.get().cloned()
}

/// A new remote API password (clients with the old one must reconnect with this).
pub fn new_remote_password() -> Option<String> {
    if keychain_off() {
        return Some(dev_password());
    }
    let p = lightair_remote::new_password();
    remote_entry()?.set_password(&p).ok()?;
    Some(p)
}

const CONNECTION: &str = "Lightair connection";

/// A connected service's token ("streamlabs", "streamelements", …).
pub fn connection_token(service: &str) -> Option<String> {
    if keychain_off() {
        return None;
    }
    keyring::Entry::new(CONNECTION, service).ok()?.get_password().ok().filter(|t| !t.is_empty())
}

pub fn set_connection_token(service: &str, token: &str) -> Result<(), String> {
    if keychain_off() {
        return Err("the Keychain is off for this run (LIGHTAIR_NO_KEYCHAIN)".into());
    }
    let entry = keyring::Entry::new(CONNECTION, service).map_err(|e| e.to_string())?;
    if token.is_empty() {
        let _ = entry.delete_credential();
        Ok(())
    } else {
        entry.set_password(token).map_err(|e| e.to_string())
    }
}

const GUESTS: &str = "Lightair guests";

/// Guests' secrets kept while the Keychain is off: this run's only.
static RUN_GUESTS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// One of the guests' secrets, by name: this Mac's key for lightair.app (`guests-host-key`), a
/// guest's own link (`link-<person>`), the relay's and the storage's keys, the Cloudflare token.
pub fn guest_secret(name: &str) -> Option<String> {
    if keychain_off() {
        let all = RUN_GUESTS.lock().unwrap_or_else(|e| e.into_inner());
        return all.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    }
    keyring::Entry::new(GUESTS, name).ok()?.get_password().ok().filter(|v| !v.is_empty())
}

/// Keeps one of the guests' secrets (empty: forgets it).
pub fn set_guest_secret(name: &str, value: &str) -> Result<(), String> {
    if keychain_off() {
        let mut all = RUN_GUESTS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(n, _)| n != name);
        if !value.is_empty() {
            all.push((name.to_string(), value.to_string()));
        }
        return Ok(());
    }
    let entry = keyring::Entry::new(GUESTS, name).map_err(|e| e.to_string())?;
    if value.is_empty() {
        let _ = entry.delete_credential();
        Ok(())
    } else {
        entry.set_password(value).map_err(|e| e.to_string())
    }
}
