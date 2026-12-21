//! Connect Cloudflare: a relay and storage for guests in the host's own Cloudflare account, from
//! one pasted API token. Through Cloudflare's API Lightair makes a Realtime TURN key (the relay),
//! creates an R2 bucket with a CORS rule letting guests' pages `PUT` into it from lightair.app,
//! and tests both (a real relay login, a small upload and delete), ticking each part as it's
//! done; a part that fails says why in plain words, with Try again. The token, the relay's key
//! and the bucket's keys are kept in the Keychain, never in a file or a project.
//!
//! Test copies point the API at a stand-in on this computer (`LIGHTAIR_CHECK_CLOUDFLARE`, and
//! `LIGHTAIR_CHECK_R2` for the bucket): no account is touched.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests::api::{Relay, Storage};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::{StudioWindow, store};
use crate::ui::{self, tok};

/// The bucket guests' recordings go into.
pub const BUCKET: &str = "lightair-guests";
/// Where guests' pages upload from (the bucket's CORS rule lets them).
const PAGE_ORIGIN: &str = "https://lightair.app";
/// Cloudflare's token page, with what Lightair needs filled in.
/// (`workers_r2` and `account_settings` are keys Cloudflare documents for token links; Realtime
/// has no documented key, so its permission is added by hand: "Cloudflare Realtime: Edit".)
pub const TOKEN_PAGE: &str = "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=%5B%7B%22key%22%3A%22workers_r2%22%2C%22type%22%3A%22edit%22%7D%2C%7B%22key%22%3A%22account_settings%22%2C%22type%22%3A%22read%22%7D%5D&accountId=*&zoneId=all&name=Lightair%20guests";

/// Cloudflare's API, its Realtime API and an account's R2 address (or stand-ins in a test copy).
struct Api {
    base: String,
    realtime: String,
    r2: Option<String>,
    agent: ureq::Agent,
}

impl Api {
    fn new() -> Api {
        let stand_in = crate::secrets::hook_var("LIGHTAIR_CHECK_CLOUDFLARE");
        let agent = ureq::Agent::config_builder()
            .tls_config(lightair_live::net::tls_config())
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Api {
            base: stand_in.clone().unwrap_or_else(|| "https://api.cloudflare.com".into()),
            realtime: stand_in
                .map_or_else(|| lightair_host::guests::api::Relay::cloudflare("", "").endpoint, |s| format!("{s}/v1")),
            r2: crate::secrets::hook_var("LIGHTAIR_CHECK_R2"),
            agent,
        }
    }

    fn r2_endpoint(&self, account: &str) -> String {
        self.r2.clone().unwrap_or_else(|| format!("https://{account}.r2.cloudflarestorage.com"))
    }

    /// One call to the API: its status and its answer.
    fn call(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> Result<(u16, Value), String> {
        let url = format!("{}/client/v4{path}", self.base);
        let req = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.map(|b| b.to_string()).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let mut res = self
            .agent
            .run(req)
            .map_err(|_| "Couldn't reach Cloudflare. Check your connection and try again.".to_string())?;
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(1 << 20).read_to_string().unwrap_or_default();
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    fn send(&self, method: &str, url: &str, body: Vec<u8>) -> Result<u16, String> {
        let req = ureq::http::Request::builder().method(method).uri(url).body(body).map_err(|e| e.to_string())?;
        let res = self
            .agent
            .run(req)
            .map_err(|_| "Couldn't reach your bucket. Check your connection and try again.".to_string())?;
        Ok(res.status().as_u16())
    }
}

/// Cloudflare's own words for a failed call, if it gave any.
fn said(v: &Value) -> Option<String> {
    v["errors"].as_array()?.first()?["message"].as_str().map(str::to_string)
}

/// A part of connecting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Step {
    #[default]
    Waiting,
    Running,
    /// Done, with a detail to show beside it.
    Done(String),
    Failed(String),
    /// Not asked for.
    Skipped,
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub relay: Step,
    pub bucket: Step,
    pub test: Step,
    pub finished: bool,
}

impl Progress {
    fn failed(&self) -> bool {
        [&self.relay, &self.bucket, &self.test].iter().any(|s| matches!(s, Step::Failed(_)))
    }
}

/// Connect Cloudflare, while open.
pub(in crate::shell) struct Connect {
    token: Entity<InputState>,
    relay: bool,
    storage: bool,
    progress: Option<Arc<Mutex<Progress>>>,
    /// The relay key made by an earlier try (Try again uses it rather than making another).
    made_relay: Arc<Mutex<Option<Relay>>>,
    last_token: Option<String>,
}

/// What a connection made, kept in the Keychain.
struct Made {
    relay: Option<Relay>,
    storage: Option<Storage>,
    account: String,
}

/// The relay kept in the Keychain (Settings › Guests' Relay: Cloudflare).
pub(super) fn kept_relay() -> Option<Relay> {
    let v: Value = serde_json::from_str(&crate::secrets::guest_secret("relay")?).ok()?;
    let mut r = Relay::cloudflare(v["keyId"].as_str()?, v["token"].as_str()?);
    if let Some(e) = v["endpoint"].as_str() {
        r.endpoint = e.into();
    }
    Some(r)
}

/// The storage kept in the Keychain (Settings › Guests' recordings: Cloudflare R2).
pub(super) fn kept_storage() -> Option<Storage> {
    let v: Value = serde_json::from_str(&crate::secrets::guest_secret("storage")?).ok()?;
    let mut s =
        Storage::r2(v["account"].as_str()?, v["bucket"].as_str()?, v["accessKeyId"].as_str()?, v["secret"].as_str()?);
    if let Some(e) = v["endpoint"].as_str() {
        s.endpoint = e.into();
    }
    Some(s)
}

fn keep(made: &Made, token: &str) -> Result<(), String> {
    crate::secrets::set_guest_secret("cloudflare-token", token)?;
    if let Some(r) = &made.relay {
        let v = json!({"keyId": r.key_id, "token": r.api_token, "endpoint": r.endpoint});
        crate::secrets::set_guest_secret("relay", &v.to_string())?;
    }
    if let Some(s) = &made.storage {
        let v = json!({"account": made.account, "bucket": s.bucket, "accessKeyId": s.access_key_id, "secret": s.secret_access_key, "endpoint": s.endpoint});
        crate::secrets::set_guest_secret("storage", &v.to_string())?;
    }
    Ok(())
}

/// Tests the relay: one call's logins (how long it took).
pub(super) fn test_relay(relay: &Relay) -> Result<String, String> {
    let t = Instant::now();
    let logins = relay.logins()?;
    if logins.is_empty() {
        return Err("The relay answered with no logins.".into());
    }
    Ok(format!("relay {} ms", t.elapsed().as_millis()))
}

/// Tests the storage: a small upload, then its delete.
pub(super) fn test_storage(storage: &Storage) -> Result<String, String> {
    let api = Api::new();
    let object = format!("lightair-test/{}", chrono::Utc::now().timestamp_millis());
    let put = storage.presign("PUT", &object, 300, SystemTime::now())?;
    match api.send("PUT", &put, b"Lightair test".to_vec())? {
        200..=299 => {}
        403 => return Err("Couldn't upload: this key can't write to this bucket".into()),
        404 => return Err("Couldn't upload: the bucket isn't there".into()),
        s => return Err(format!("Couldn't upload: the bucket answered {s}")),
    }
    let delete = storage.presign("DELETE", &object, 300, SystemTime::now())?;
    match api.send("DELETE", &delete, Vec::new())? {
        200..=299 => Ok("upload ok".into()),
        s => Err(format!("Uploaded, but couldn't delete it again (the bucket answered {s})")),
    }
}

/// Makes each part through Cloudflare's API and tests it, reporting as it goes.
fn connect(
    token: &str,
    relay: bool,
    storage: bool,
    progress: &Mutex<Progress>,
    made_relay: &Mutex<Option<Relay>>,
) -> Option<Made> {
    let api = Api::new();
    let set = |f: &dyn Fn(&mut Progress)| f(&mut progress.lock());
    let fail_at = |which: u8, why: String| {
        let mut p = progress.lock();
        let step = match which {
            0 => &mut p.relay,
            1 => &mut p.bucket,
            _ => &mut p.test,
        };
        *step = Step::Failed(why);
        p.finished = true;
    };
    let first = if relay { 0 } else { 1 };
    // the token: whose it is
    let (token_id, account) =
        match (api.call("GET", "/user/tokens/verify", token, None), api.call("GET", "/accounts", token, None)) {
            (Ok((200, v)), Ok((200, a))) => match (v["result"]["id"].as_str(), a["result"][0]["id"].as_str()) {
                (Some(id), Some(acct)) => (id.to_string(), acct.to_string()),
                (_, None) => {
                    fail_at(
                        first,
                        "This token can't see your account. Give it Account Settings: Read, then paste it again."
                            .into(),
                    );
                    return None;
                }
                _ => {
                    fail_at(first, "Cloudflare's answer wasn't what Lightair expected. Try again in a moment.".into());
                    return None;
                }
            },
            (Err(e), _) | (_, Err(e)) => {
                fail_at(first, e);
                return None;
            }
            _ => {
                fail_at(first, "Cloudflare didn't accept this token. Paste it again, or make a new one.".into());
                return None;
            }
        };
    let mut made = Made { relay: None, storage: None, account: account.clone() };
    // the relay: a Realtime TURN key
    let earlier = made_relay.lock().clone();
    if let (true, Some(r)) = (relay, earlier) {
        // made by an earlier try with this token: not made again
        made.relay = Some(r);
        set(&|p| p.relay = Step::Done(String::new()));
    } else if relay {
        set(&|p| p.relay = Step::Running);
        match api.call(
            "POST",
            &format!("/accounts/{account}/calls/turn_keys"),
            token,
            Some(json!({"name": "Lightair guests"})),
        ) {
            Ok((200..=299, v)) => match (v["result"]["uid"].as_str(), v["result"]["key"].as_str()) {
                (Some(uid), Some(key)) => {
                    let mut r = Relay::cloudflare(uid, key);
                    r.endpoint = api.realtime.clone();
                    *made_relay.lock() = Some(r.clone());
                    made.relay = Some(r);
                    set(&|p| p.relay = Step::Done(String::new()));
                }
                _ => {
                    fail_at(0, "Cloudflare made no relay key. Try again in a moment.".into());
                    return None;
                }
            },
            Ok((401 | 403, _)) => {
                fail_at(
                    0,
                    "This token can't make relay keys. Give it Cloudflare Realtime: Edit, then paste it again.".into(),
                );
                return None;
            }
            Ok((_, v)) => {
                fail_at(0, said(&v).unwrap_or_else(|| "Cloudflare made no relay key. Try again in a moment.".into()));
                return None;
            }
            Err(e) => {
                fail_at(0, e);
                return None;
            }
        }
    } else {
        set(&|p| p.relay = Step::Skipped);
    }
    // the storage: the bucket (it may be there from before), its CORS rule, its keys
    if storage {
        set(&|p| p.bucket = Step::Running);
        let created =
            api.call("POST", &format!("/accounts/{account}/r2/buckets"), token, Some(json!({"name": BUCKET})));
        let there = match &created {
            Ok((200..=299, _)) => true,
            Ok((409, _)) => true,
            Ok((_, v)) => v["errors"].as_array().is_some_and(|e| e.iter().any(|e| e["code"].as_u64() == Some(10004))),
            Err(_) => false,
        };
        if !there {
            let why = match created {
                Ok((401 | 403, _)) => {
                    "This token can't create buckets. Give it Workers R2 Storage: Edit, then paste it again."
                        .to_string()
                }
                Ok((_, v)) => {
                    said(&v).unwrap_or_else(|| "Cloudflare didn't create the bucket. Try again in a moment.".into())
                }
                Err(e) => e,
            };
            fail_at(1, why);
            return None;
        }
        let rule = json!({"rules": [{"allowed": {"origins": [PAGE_ORIGIN], "methods": ["PUT"], "headers": ["content-type"]}, "maxAgeSeconds": 3600}]});
        match api.call("PUT", &format!("/accounts/{account}/r2/buckets/{BUCKET}/cors"), token, Some(rule)) {
            Ok((200..=299, _)) => {}
            Ok((_, v)) => {
                fail_at(
                    1,
                    said(&v).map_or_else(
                        || "The bucket is there, but guests' pages can't upload to it yet. Try again.".into(),
                        |s| format!("The bucket is there, but its upload rule wasn't set: {s}"),
                    ),
                );
                return None;
            }
            Err(e) => {
                fail_at(1, e);
                return None;
            }
        }
        // R2's keys from the token: its id, and the SHA-256 of its value
        let secret: String = {
            use sha2::Digest;
            sha2::Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
        };
        let mut s = Storage::r2(&account, BUCKET, &token_id, &secret);
        s.endpoint = api.r2_endpoint(&account);
        made.storage = Some(s);
        set(&|p| p.bucket = Step::Done(BUCKET.into()));
    } else {
        set(&|p| p.bucket = Step::Skipped);
    }
    // the test: a real relay login and a real upload
    set(&|p| p.test = Step::Running);
    let mut said_ok = Vec::new();
    if let Some(r) = &made.relay {
        match test_relay(r) {
            Ok(t) => said_ok.push(t),
            Err(e) => {
                fail_at(2, format!("The relay didn't give a login: {e}"));
                return None;
            }
        }
    }
    if let Some(s) = &made.storage {
        match test_storage(s) {
            Ok(t) => said_ok.push(t),
            Err(e) => {
                fail_at(2, e);
                return None;
            }
        }
    }
    let detail = said_ok.join(" · ");
    set(&|p| {
        p.test = Step::Done(detail.clone());
        p.finished = true;
    });
    Some(made)
}

impl StudioWindow {
    pub(in crate::shell) fn open_connect_cloudflare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        super::service();
        let token = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the token").masked(true));
        self.guests_ui.connect = Some(Connect {
            token,
            relay: true,
            storage: true,
            progress: None,
            made_relay: Arc::new(Mutex::new(None)),
            last_token: None,
        });
        self.run_guests(cx);
        cx.notify();
    }

    /// The check driver: the token typed in and Connect pressed.
    pub(in crate::shell) fn connect_cloudflare_with(
        &mut self,
        token: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guests_ui.connect.is_none() {
            self.open_connect_cloudflare(window, cx);
        }
        if let Some(c) = &self.guests_ui.connect {
            c.token.update(cx, |s, cx| s.set_value(token.to_string(), window, cx));
        }
        self.start_connect(cx);
    }

    fn start_connect(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &mut self.guests_ui.connect else { return };
        let token = c.token.read(cx).value().trim().to_string();
        if token.is_empty() || c.progress.as_ref().is_some_and(|p| !p.lock().finished) {
            return;
        }
        let progress = Arc::new(Mutex::new(Progress::default()));
        c.progress = Some(progress.clone());
        let (relay, storage, made_relay) = (c.relay, c.storage, c.made_relay.clone());
        // another token: a key made with the last one isn't this one's
        if c.progress.is_some() && made_relay.lock().is_some() && c.last_token.as_deref() != Some(token.as_str()) {
            *made_relay.lock() = None;
        }
        c.last_token = Some(token.clone());
        let (tx, rx) = futures_channel::oneshot::channel();
        let p = progress.clone();
        let t = token.clone();
        std::thread::spawn(move || {
            let made = connect(&t, relay, storage, &p, &made_relay);
            let kept = made.as_ref().map(|m| keep(m, &t));
            let _ = tx.send((made, kept));
        });
        cx.spawn(async move |this, cx| {
            let mut seen = String::new();
            let mut rx = rx;
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let now = format!("{:?}", progress.lock());
                if now != seen {
                    seen = now;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                if let Ok(Some((made, kept))) = rx.try_recv() {
                    let _ = this.update(cx, |_, cx| {
                        if let (Some(m), Some(Ok(()))) = (made, kept) {
                            store::set_settings(|s| {
                                s.account = Some(m.account.clone());
                                if m.relay.is_some() {
                                    s.relay = true;
                                }
                                if m.storage.is_some() {
                                    s.storage = true;
                                    s.bucket = Some(BUCKET.into());
                                }
                            });
                            super::service();
                            if let Some(r) = m.relay {
                                super::set_relay_storage(Some(Some(r)), None);
                            }
                            if let Some(s) = m.storage
                                && store::settings().dest() == store::Dest::R2
                            {
                                super::set_relay_storage(None, Some(Some(s)));
                            }
                        }
                        cx.notify();
                    });
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Settings › Guests' Test, for the relay or the storage: on a thread of its own.
    pub(in crate::shell) fn test_guest_setting(&mut self, what: &'static str, cx: &mut Context<Self>) {
        if self.guests_ui.tests.get(what).is_some_and(Option::is_none) {
            return;
        }
        self.guests_ui.tests.insert(what, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match what {
                        "relay" => {
                            kept_relay().ok_or_else(|| "No relay is set.".to_string()).and_then(|r| test_relay(&r))
                        }
                        _ => kept_storage()
                            .ok_or_else(|| "No storage is connected.".to_string())
                            .and_then(|s| test_storage(&s)),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.guests_ui.tests.insert(what, Some(result));
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the Cloudflare connection: the relay and storage go, their keys leave the
    /// Keychain (the token stays valid at Cloudflare until it's revoked there).
    pub(in crate::shell) fn disconnect_cloudflare(&mut self, cx: &mut Context<Self>) {
        for name in ["cloudflare-token", "relay", "storage"] {
            let _ = crate::secrets::set_guest_secret(name, "");
        }
        store::set_settings(|s| {
            s.relay = false;
            s.storage = false;
            s.account = None;
            s.bucket = None;
            s.recordings = None;
        });
        super::service();
        super::set_relay_storage(Some(None), Some(None));
        self.guests_ui.tests.clear();
        cx.notify();
    }

    pub(in crate::shell) fn close_connect(&mut self, cx: &mut Context<Self>) {
        self.guests_ui.connect = None;
        cx.notify();
    }

    /// The Connect Cloudflare sheet.
    pub(in crate::shell) fn connect_cloudflare_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.guests_ui.connect.as_ref()?;
        let progress = c.progress.as_ref().map(|p| p.lock().clone());
        let open_page = |id: &'static str| {
            Button::new(id)
                .label("Open Cloudflare")
                .icon(ui::icon("external-link"))
                .small()
                .outline()
                .on_click(|_, _, cx| cx.open_url(TOKEN_PAGE))
        };
        let body = match &progress {
            None => {
                let number = |n: &'static str| {
                    div()
                        .flex_none()
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(tok::bg_selected())
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(n)
                };
                let toggle = |id: &'static str, label: &'static str, on: bool, which: u8| {
                    div().flex().items_center().h(px(32.)).child(div().flex_1().text_size(px(12.5)).child(label)).child(
                        ui::switch(id, on).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(c) = &mut this.guests_ui.connect {
                                if which == 0 {
                                    c.relay = !c.relay;
                                } else {
                                    c.storage = !c.storage;
                                }
                            }
                            cx.notify();
                        })),
                    )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(number("1"))
                            .child(div().flex_1().text_size(px(12.5)).child("Make a token"))
                            .child(open_page("cf-open")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(number("2"))
                            .child(div().text_size(px(12.5)).child("Paste it here")),
                    )
                    .child(div().pl(px(30.)).child(Input::new(&c.token).small()))
                    .child(div().h(px(1.)).bg(tok::border()))
                    .child(toggle("cf-relay", "Relay", c.relay, 0))
                    .child(toggle("cf-storage", "Storage for guests' recordings", c.storage, 1))
            }
            Some(p) => {
                let step =
                    |name: &'static str, label_doing: &'static str, label_done: &'static str, s: &Step| {
                        let (icon, colour, label, detail, why): (&str, Hsla, &str, Option<String>, Option<String>) =
                            match s {
                                Step::Waiting => ("circle", tok::text_tertiary(), name, None, None),
                                Step::Running => ("loader", tok::text_secondary(), label_doing, None, None),
                                Step::Done(d) => {
                                    ("circle-check", tok::ok(), label_done, (!d.is_empty()).then(|| d.clone()), None)
                                }
                                Step::Failed(w) => ("circle-x", tok::error(), name, None, Some(w.clone())),
                                Step::Skipped => {
                                    ("circle-minus", tok::text_tertiary(), name, Some("not asked for".into()), None)
                                }
                            };
                        let waiting = matches!(s, Step::Waiting | Step::Skipped);
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .min_h(px(24.))
                                    .child(ui::icon(icon).size(px(15.)).text_color(colour))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(12.5))
                                            .text_color(if waiting { tok::text_tertiary() } else { tok::text() })
                                            .child(label),
                                    )
                                    .children(detail.map(|d| {
                                        div()
                                            .text_size(px(11.))
                                            .font_family(crate::ui::MONO)
                                            .text_color(tok::text_secondary())
                                            .child(d)
                                    })),
                            )
                            .children(why.map(|w| {
                                div().pl(px(25.)).text_size(px(12.)).text_color(tok::text_secondary()).child(w)
                            }))
                    };
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(step("Relay key", "Making the relay key…", "Relay key made", &p.relay))
                    .child(step("Storage bucket", "Creating the storage bucket…", "Storage bucket created", &p.bucket))
                    .child(step("Test", "Testing…", "Tested", &p.test))
                    .when(p.finished && !p.failed(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(ui::icon("key-round").size(px(13.)).text_color(tok::text_tertiary()))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(tok::text_secondary())
                                        .child("The token is kept in your Keychain."),
                                ),
                        )
                    })
            }
        };
        let running = progress.as_ref().is_some_and(|p| !p.finished);
        let failed = progress.as_ref().is_some_and(Progress::failed);
        let ready = progress.as_ref().is_some_and(|p| p.finished && !p.failed());
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .when(!ready, |d| {
                d.child(
                    Button::new("cf-cancel")
                        .label("Cancel")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.close_connect(cx))),
                )
            })
            .child(div().flex_1())
            .when(failed, |d| {
                d.child(open_page("cf-open-again")).child(
                    Button::new("cf-again")
                        .label("Try again")
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.start_connect(cx))),
                )
            })
            .when(!failed && !ready, |d| {
                let empty = c.token.read(cx).value().trim().is_empty() || !(c.relay || c.storage);
                d.child(
                    Button::new("cf-connect")
                        .label("Connect")
                        .small()
                        .primary()
                        .disabled(running || empty)
                        .on_click(cx.listener(|this, _, _, cx| this.start_connect(cx))),
                )
            })
            .when(ready, |d| {
                d.child(
                    Button::new("cf-done")
                        .label("Done")
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.close_connect(cx))),
                )
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(96.))
                .bg(tok::scrim())
                .occlude()
                .child(
                    div()
                        .id("connect-cloudflare")
                        .w(px(400.))
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(
                            div()
                                .h(px(48.))
                                .flex()
                                .items_center()
                                .px_4()
                                .border_b_1()
                                .border_color(tok::border())
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Connect Cloudflare"),
                                )
                                .child(
                                    ui::icon_button("cf-close", "x", tok::text_secondary())
                                        .on_click(cx.listener(|this, _, _, cx| this.close_connect(cx))),
                                ),
                        )
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
