//! What Lightair needs macOS to allow, checked as it is now (Settings › Permissions): each with
//! what it's for, whether it's allowed, and the way to allow it (ask, or the right pane of
//! System Settings).

/// Where a permission stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Allowed,
    /// macOS hasn't asked yet (it asks when Lightair first needs it, or with Allow).
    NotAsked,
    /// Refused, or not allowed yet.
    Denied,
    /// macOS doesn't say until it's used (it asks then).
    AskedOnUse,
    /// Nothing to check now (the app it's about isn't open).
    NotNow,
}

pub struct Permission {
    pub key: &'static str,
    pub name: &'static str,
    pub why: &'static str,
    pub state: State,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    #[repr(C)]
    struct AEDesc {
        descriptor_type: u32,
        data_handle: *mut c_void,
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn AECreateDesc(type_code: u32, data: *const c_void, size: isize, result: *mut AEDesc) -> i16;
        fn AEDisposeDesc(desc: *mut AEDesc) -> i16;
        fn AEDeterminePermissionToAutomateTarget(target: *const AEDesc, class: u32, id: u32, ask: u8) -> i32;
    }

    #[link(name = "CoreBluetooth", kind = "framework")]
    unsafe extern "C" {}

    /// CBManagerAuthorization: 0 not asked, 1 restricted, 2 denied, 3 allowed.
    pub fn bluetooth() -> isize {
        use objc2::msg_send;
        use objc2::runtime::AnyClass;
        let Some(class) = AnyClass::get(c"CBManager") else { return 0 };
        unsafe { msg_send![class, authorization] }
    }

    pub fn screen() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn ask_screen() {
        unsafe { CGRequestScreenCaptureAccess() };
    }

    type Preflight = unsafe extern "C" fn(service: *const c_void, options: *const c_void) -> i32;
    type Request = unsafe extern "C" fn(service: *const c_void, options: *const c_void, done: &block2::Block<dyn Fn(u8)>);

    /// macOS's own permission calls (TCC), for what has no public one: system audio recording,
    /// which Core Audio process taps need. Private, so loaded at run time: `None` if a macOS
    /// release drops them.
    fn tcc() -> Option<(Preflight, Request)> {
        use std::sync::OnceLock;
        static TCC: OnceLock<Option<(usize, usize)>> = OnceLock::new();
        let (p, r) = (*TCC.get_or_init(|| unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC".as_ptr(), libc::RTLD_LAZY);
            if lib.is_null() {
                return None;
            }
            let p = libc::dlsym(lib, c"TCCAccessPreflight".as_ptr());
            let r = libc::dlsym(lib, c"TCCAccessRequest".as_ptr());
            (!p.is_null() && !r.is_null()).then_some((p as usize, r as usize))
        }))?;
        Some(unsafe { (std::mem::transmute::<usize, Preflight>(p), std::mem::transmute::<usize, Request>(r)) })
    }

    const AUDIO_CAPTURE: &str = "kTCCServiceAudioCapture";

    /// System audio recording: Some(Some(true)) allowed, Some(Some(false)) refused, Some(None)
    /// not asked yet; None if macOS can't say. Asks macOS's permission service (waits on it).
    pub fn system_audio() -> Option<Option<bool>> {
        let (preflight, _) = tcc()?;
        let service = objc2_foundation::NSString::from_str(AUDIO_CAPTURE);
        let status = unsafe { preflight(objc2::rc::Retained::as_ptr(&service).cast(), std::ptr::null()) };
        match status {
            0 => Some(Some(true)),
            1 => Some(Some(false)),
            2 => Some(None),
            _ => None,
        }
    }

    /// Asks for system audio recording (macOS's prompt, once). False if it can't be asked.
    pub fn ask_system_audio() -> bool {
        let Some((_, request)) = tcc() else { return false };
        let service = objc2_foundation::NSString::from_str(AUDIO_CAPTURE);
        let done = block2::RcBlock::new(|_granted: u8| {});
        unsafe { request(objc2::rc::Retained::as_ptr(&service).cast(), std::ptr::null(), &done) };
        true
    }

    /// May Lightair send Apple Events to the app `bundle`: Some(true) yes, Some(false) no,
    /// None not asked yet; Err(()) the app isn't open. `ask` asks (waits for the answer).
    pub fn automation(bundle: &str, ask: bool) -> Result<Option<bool>, ()> {
        const BUNDLE: u32 = u32::from_be_bytes(*b"bund");
        const ANY: u32 = u32::from_be_bytes(*b"****");
        let mut desc = AEDesc { descriptor_type: 0, data_handle: std::ptr::null_mut() };
        if unsafe { AECreateDesc(BUNDLE, bundle.as_ptr().cast(), bundle.len() as isize, &mut desc) } != 0 {
            return Err(());
        }
        let status = unsafe { AEDeterminePermissionToAutomateTarget(&desc, ANY, ANY, ask as u8) };
        unsafe { AEDisposeDesc(&mut desc) };
        match status {
            0 => Ok(Some(true)),
            -1743 => Ok(Some(false)),
            -1744 => Ok(None),
            // procNotFound: not open
            _ => Err(()),
        }
    }
}

/// May Lightair control Spotify or Music, as last checked. The check (an Apple Event question
/// to macOS and the app) can wait a long time, even without asking, so it never runs where it's
/// asked for (a view drawing): it runs on a thread of its own, at most every two seconds, and
/// this says what it last found (not now, until it has). A check that never ends holds up only
/// its own thread, and no other starts meanwhile.
#[cfg(target_os = "macos")]
fn music_state() -> State {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    struct Checked {
        state: State,
        at: Option<Instant>,
        running: bool,
    }
    static CHECKED: Mutex<Checked> = Mutex::new(Checked { state: State::NotNow, at: None, running: false });
    let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if !c.running && c.at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
        c.running = true;
        std::thread::spawn(|| {
            // the first music app that's open
            let state = ["com.spotify.client", "com.apple.Music"]
                .iter()
                .map(|b| mac::automation(b, false))
                .find(|r| r.is_ok())
                .map_or(State::NotNow, |r| match r {
                    Ok(Some(true)) => State::Allowed,
                    Ok(Some(false)) => State::Denied,
                    _ => State::NotAsked,
                });
            let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
            *c = Checked { state, at: Some(Instant::now()), running: false };
        });
    }
    c.state
}

/// May Lightair record system audio, as last checked. The check waits on macOS's permission
/// service, so like [`music_state`] it runs on a thread of its own, at most every two seconds,
/// and this says what it last found ("asked on first use" until it has, or if macOS can't say).
#[cfg(target_os = "macos")]
fn system_audio_state() -> State {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    struct Checked {
        state: State,
        at: Option<Instant>,
        running: bool,
    }
    static CHECKED: Mutex<Checked> = Mutex::new(Checked { state: State::AskedOnUse, at: None, running: false });
    let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if !c.running && c.at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
        c.running = true;
        std::thread::spawn(|| {
            let state = match mac::system_audio() {
                Some(Some(true)) => State::Allowed,
                Some(Some(false)) => State::Denied,
                Some(None) => State::NotAsked,
                None => State::AskedOnUse,
            };
            let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
            *c = Checked { state, at: Some(Instant::now()), running: false };
        });
    }
    c.state
}

/// The file saying this copy of Lightair has used the local network, so macOS has asked about
/// it. Named for the app's bundle id: test copies share Lightair's data folder but macOS keeps
/// their permissions apart.
#[cfg(target_os = "macos")]
fn local_network_marker() -> std::path::PathBuf {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSString;
    let id = AnyClass::get(c"NSBundle")
        .and_then(|class| {
            let bundle: Option<Retained<objc2::runtime::AnyObject>> = unsafe { msg_send![class, mainBundle] };
            let id: Option<Retained<NSString>> = unsafe { msg_send![&*bundle?, bundleIdentifier] };
            id.map(|s| s.to_string())
        })
        .unwrap_or_else(|| "unbundled".into());
    lightair_platform::paths::data_dir().join(format!("local-network-used-{id}"))
}

/// Lightair has just used the local network (it's advertising itself to phones): from now on
/// Settings › Permissions checks whether macOS allows it, which can't be done before without
/// macOS asking.
pub fn local_network_used() {
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        let marker = local_network_marker();
        if !marker.exists() {
            let _ = std::fs::write(marker, b"");
        }
    });
}

/// May Lightair reach the local network. macOS has no way to ask, so once Lightair has used it
/// (and macOS has asked), one mDNS query is sent and macOS's answer to it read: refused is "no
/// route to host". Before then, or with no network to send on, "asked on first use". On a
/// thread of its own, at most every five seconds, like [`music_state`].
#[cfg(target_os = "macos")]
fn local_network_state() -> State {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    struct Checked {
        state: State,
        at: Option<Instant>,
        running: bool,
    }
    static CHECKED: Mutex<Checked> = Mutex::new(Checked { state: State::AskedOnUse, at: None, running: false });
    let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if !c.running && c.at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
        c.running = true;
        std::thread::spawn(|| {
            let state = if local_network_marker().exists() { probe_local_network() } else { State::AskedOnUse };
            let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
            *c = Checked { state, at: Some(Instant::now()), running: false };
        });
    }
    c.state
}

/// One mDNS query (for Lightair's own service) from the first local network interface that's up.
#[cfg(target_os = "macos")]
fn probe_local_network() -> State {
    use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
    let Some(local) = local_ipv4() else { return State::AskedOnUse };
    let Ok(socket) = UdpSocket::bind(SocketAddrV4::new(local, 0)) else { return State::AskedOnUse };
    // header (no id, a query, one question), then _lightair._tcp.local, PTR, IN
    let mut query = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in ["_lightair", "_tcp", "local"] {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, 12, 0, 1]);
    match socket.send_to(&query, SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353)) {
        Ok(_) => State::Allowed,
        Err(e) if e.raw_os_error() == Some(libc::EHOSTUNREACH) => State::Denied,
        Err(_) => State::AskedOnUse,
    }
}

/// The IPv4 address of the first interface that's up, not loopback and can multicast.
#[cfg(target_os = "macos")]
fn local_ipv4() -> Option<std::net::Ipv4Addr> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut found = None;
    let mut at = list;
    while let Some(i) = unsafe { at.as_ref() } {
        let flags = i.ifa_flags as i32;
        let wanted = libc::IFF_UP | libc::IFF_RUNNING | libc::IFF_MULTICAST;
        if flags & wanted == wanted && flags & libc::IFF_LOOPBACK == 0 && !i.ifa_addr.is_null() {
            let addr = unsafe { &*i.ifa_addr };
            if addr.sa_family as i32 == libc::AF_INET {
                let v4 = unsafe { &*(i.ifa_addr as *const libc::sockaddr_in) };
                found = Some(std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)));
                break;
            }
        }
        at = i.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    found
}

/// Screen recording, camera, microphone, input monitoring, accessibility and Bluetooth, as the
/// system last answered.
#[derive(Clone, Copy, PartialEq)]
struct Slow {
    screen: State,
    camera: State,
    microphone: State,
    input: State,
    accessibility: State,
    bluetooth: State,
}

fn ask_slow() -> Slow {
    use lightair_host::access::{Media, allowed};
    let av = |m| match allowed(m) {
        Some(true) => State::Allowed,
        Some(false) => State::Denied,
        None => State::NotAsked,
    };
    #[cfg(target_os = "macos")]
    let (screen, bluetooth) = (
        if mac::screen() { State::Allowed } else { State::Denied },
        match mac::bluetooth() {
            3 => State::Allowed,
            0 => State::AskedOnUse,
            _ => State::Denied,
        },
    );
    #[cfg(not(target_os = "macos"))]
    let (screen, bluetooth) = (State::Allowed, State::AskedOnUse);
    let yes = |on: bool| if on { State::Allowed } else { State::Denied };
    Slow {
        screen,
        camera: av(Media::Camera),
        microphone: av(Media::Microphone),
        input: yes(lightair_platform::input::can_listen()),
        accessibility: yes(lightair_host::text_focus::allowed()),
        bluetooth,
    }
}

/// Asking the system about these takes tens of milliseconds (67 ms together on a Mac), too
/// long for a draw. The first call asks; later ones return the last answers at once and ask again
/// on a thread of their own, at most every second, like [`music_state`].
fn slow() -> Slow {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    struct Checked {
        answers: Option<Slow>,
        at: Option<Instant>,
        running: bool,
    }
    static CHECKED: Mutex<Checked> = Mutex::new(Checked { answers: None, at: None, running: false });
    let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(answers) = c.answers else {
        let answers = ask_slow();
        *c = Checked { answers: Some(answers), at: Some(Instant::now()), running: false };
        return answers;
    };
    if !c.running && c.at.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
        c.running = true;
        std::thread::spawn(|| {
            let answers = ask_slow();
            let mut c = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
            let new = c.answers != Some(answers);
            *c = Checked { answers: Some(answers), at: Some(Instant::now()), running: false };
            drop(c);
            // (what setup and Settings show draws again)
            if new {
                crate::slow::changed();
            }
        });
    }
    answers
}

/// Every permission, as it stands now. Never waits on macOS (it's read as views draw).
pub fn all() -> Vec<Permission> {
    let Slow { screen, camera, microphone, input, accessibility, bluetooth } = slow();
    #[cfg(target_os = "macos")]
    let (music, system_audio, network) = (music_state(), system_audio_state(), local_network_state());
    #[cfg(not(target_os = "macos"))]
    let (music, system_audio, network) = (State::NotNow, State::AskedOnUse, State::AskedOnUse);
    // Windows: only camera and microphone have privacy switches for desktop apps (screen and
    // desktop audio capture, input and the network need no permission there)
    #[cfg(windows)]
    {
        let _ = (screen, music, system_audio, network, bluetooth, input, accessibility);
        vec![
            Permission { key: "camera", name: "Camera", why: "Camera objects and Effects (Settings › Privacy & security › Camera)", state: camera },
            Permission { key: "microphone", name: "Microphone", why: "Microphones in the mixer, recording and streaming (Settings › Privacy & security › Microphone)", state: microphone },
        ]
    }
    #[cfg(not(windows))]
    vec![
        Permission { key: "screen", name: "Screen recording", why: "Display, window and app capture, and their thumbnails", state: screen },
        Permission { key: "camera", name: "Camera", why: "Camera objects and Effects", state: camera },
        Permission { key: "microphone", name: "Microphone", why: "Microphones in the mixer, recording and streaming", state: microphone },
        Permission { key: "audio", name: "System audio recording", why: "Desktop and app audio. macOS asks the first time it's captured", state: system_audio },
        Permission {
            key: "input",
            name: "Input monitoring",
            why: "Zoom and clicks: following clicks and typing in screen captures",
            state: input,
        },
        Permission {
            key: "accessibility",
            name: "Accessibility",
            why: "Zoom and clicks: telling typing into a text field from other keys, and its caret. PiAir: using the computer",
            state: accessibility,
        },
        Permission { key: "music", name: "Control Spotify and Music", why: "The Now playing widget (checked while one of them is open)", state: music },
        Permission { key: "bluetooth", name: "Bluetooth", why: "Signing in with a passkey on your phone. macOS asks the first time", state: bluetooth },
        Permission { key: "network", name: "Local network", why: "Elgato Key Lights, devices on your network and remote control from them. macOS asks on first use", state: network },
    ]
}

/// One permission as it stands now, by its key; allowed where the system has none for it. Never
/// waits on macOS (but for the first time any is asked).
pub fn state(key: &str) -> State {
    all().iter().find(|p| p.key == key).map_or(State::Allowed, |p| p.state)
}

/// Asks macOS for it where it can be asked (the prompt), else opens its System Settings pane.
pub fn ask(key: &str) {
    use lightair_host::access::{Media, allowed, ask as ask_av};
    match key {
        "camera" | "microphone" => {
            let m = if key == "camera" { Media::Camera } else { Media::Microphone };
            if allowed(m).is_none() {
                ask_av(m);
                return;
            }
        }
        #[cfg(target_os = "macos")]
        "screen" => mac::ask_screen(),
        #[cfg(target_os = "macos")]
        "audio" => {
            if mac::ask_system_audio() {
                return;
            }
        }
        "accessibility" => {
            lightair_host::text_focus::ask();
            return;
        }
        "input" => {
            if !lightair_platform::input::request_listen() {
                lightair_platform::input::open_input_monitoring_settings();
            }
            return;
        }
        #[cfg(target_os = "macos")]
        "music" => {
            // waits for the answer: not on the main thread
            std::thread::spawn(|| {
                for b in ["com.spotify.client", "com.apple.Music"] {
                    let _ = mac::automation(b, true);
                }
            });
            return;
        }
        _ => {}
    }
    open_settings(key);
}

/// The permission's pane in System Settings.
pub fn open_settings(key: &str) {
    let pane = match key {
        "screen" => "Privacy_ScreenCapture",
        "camera" => "Privacy_Camera",
        "microphone" => "Privacy_Microphone",
        "audio" => "Privacy_AudioCapture",
        "input" => "Privacy_ListenEvent",
        "accessibility" => "Privacy_Accessibility",
        "music" => "Privacy_Automation",
        "network" => "Privacy_LocalNetwork",
        "bluetooth" => "Privacy_Bluetooth",
        _ => "",
    };
    if cfg!(target_os = "macos") {
        let _ = std::process::Command::new("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).spawn();
    } else if cfg!(windows) {
        let page = match key {
            "camera" => "ms-settings:privacy-webcam",
            "microphone" => "ms-settings:privacy-microphone",
            _ => "ms-settings:privacy",
        };
        // (Explorer opens Settings at a page given by its address)
        let _ = std::process::Command::new("explorer.exe").arg(page).spawn();
    }
}
