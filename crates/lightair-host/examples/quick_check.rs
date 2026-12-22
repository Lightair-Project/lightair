//! Checks a quick recording with made-up content only: a window of this program's own (a moving grid,
//! a frame counter and the clock, drawn as bits), a made-up camera, two tones. The pointer, clicks and
//! keys are made up too: it won't run without `LIGHTAIR_TEST_INPUT=1`.
//!
//! ```text
//! cargo build -p lightair-host --example quick_check --features test-hooks,lightair-platform/test-hooks
//! LIGHTAIR_TEST_INPUT=1 quick_check record out=<folder> secs=10 sound=1 camera=1 script="3 pause;4 resume"
//! ```
//!
//! `record` opens the window in a process of its own (so it isn't left out as Lightair's own is),
//! records it and prints what became of it. `target=area` records an area of the display inside the
//! window, whose surroundings are magenta; `target=film` opens no window and records made-up pictures in
//! place of a screen's (for the long ones). `script`: "seconds what" steps, split by `;` (see `step`).

#[cfg(all(target_os = "macos", feature = "test-hooks"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("window") => window::run(&args[1..]),
        Some("record") => record::run(&args[1..]),
        Some("read") => read::run(&args[1..]),
        _ => eprintln!("quick_check record out=<folder> [secs=] [target=window|area] [sound=1] [camera=1] [script=]"),
    }
}

#[cfg(not(all(target_os = "macos", feature = "test-hooks")))]
fn main() {
    eprintln!("quick_check runs on macOS, built with --features test-hooks,lightair-platform/test-hooks");
}

/// Opens a finished folder with the Editor's own reader, says what it made of it, and draws frames of
/// it (`<folder> <out>.rgba <ms>…`, 640 wide).
#[cfg(all(target_os = "macos", feature = "test-hooks"))]
mod read {
    use lightair_render::sequence::{Media, Project};

    pub fn run(args: &[String]) {
        let folder = std::path::Path::new(&args[0]);
        let mut p =
            Project::new("Quick", lightair_store::raw_timeline::Timeline::read(folder).expect("a timeline").canvas, 60);
        p.first_mut().add_parts(Media::studio_take_layout(folder), Some(0), None, None);
        let seq = &p.canvases[0].sequence;
        let take: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("take.json")).expect("a take")).expect("a take");
        println!("canvas {:?}, picture {}, display {}", seq.size, take["picture"], take["display"]);
        for t in &seq.tracks {
            for c in &t.clips {
                let m = p.media.iter().find(|m| m.id == c.media);
                println!(
                    "{:?} {:?} hidden {}: {}..{} ms of {:?}, at {:?}, {} zooms on it",
                    t.kind,
                    t.name,
                    t.hidden,
                    c.start_ms,
                    c.start_ms + c.out_ms - c.in_ms,
                    m.map(|m| (m.duration_ms, m.width, m.height)),
                    (c.transform.x, c.transform.y, c.transform.scale),
                    c.zooms.len()
                );
            }
        }
        for z in &seq.zooms {
            println!(
                "canvas zoom {}..{} ×{} at {:?}, {} camera(s) staying put",
                z.start_ms,
                z.end_ms,
                z.scale,
                z.focus,
                z.stay.len()
            );
        }
        println!(
            "item: {:?}",
            lightair_store::recordings::studio_take_item(folder).map(|i| (i.kind, i.files.len(), i.duration_ms))
        );
        if let Some(out) = args.get(1) {
            let mut r = lightair_render::seqrender::SequenceRenderer::new_with(p.first(), Some((640, 640)))
                .expect("a renderer");
            let all: Vec<u8> =
                args[2..].iter().filter_map(|t| t.parse().ok()).flat_map(|t| r.frame(t).to_vec()).collect();
            println!("frames of {:?}", all.len() / 4 / args[2..].len().max(1));
            std::fs::write(out, all).expect("the frames written");
        }
    }
}

/// What's drawn: a counter and the clock as bits, over a grid with a bar moving across it.
#[cfg(all(target_os = "macos", feature = "test-hooks"))]
mod draw {
    use lightair_host::buffers::{Buffer, from_bgra};

    /// A bit's side (pixels); 24 of the counter, 40 of the clock (ms), the highest first.
    pub const BIT: usize = 12;
    const TALL: usize = 24;

    pub struct Film {
        size: (usize, usize),
        inset: usize,
        still: Vec<u8>,
        ring: Vec<(Buffer, usize)>,
        next: usize,
    }

    fn fill(px: &mut [u8], w: usize, (x, y): (usize, usize), (bw, bh): (usize, usize), c: [u8; 3]) {
        for row in y..y + bh {
            for p in px[(row * w + x) * 4..(row * w + x + bw) * 4].as_chunks_mut::<4>().0 {
                *p = [c[2], c[1], c[0], 255];
            }
        }
    }

    impl Film {
        /// `inset`: magenta that wide around it, and green just inside that.
        pub fn new(size: (u32, u32), inset: u32, buffers: usize) -> Film {
            let (w, h, inset) = (size.0 as usize, size.1 as usize, inset as usize);
            let mut still = vec![0u8; w * h * 4];
            fill(&mut still, w, (0, 0), (w, h), [40, 44, 52]);
            for x in (0..w).step_by(60) {
                fill(&mut still, w, (x, 0), (2, h), [110, 116, 128]);
            }
            for y in (0..h).step_by(60) {
                fill(&mut still, w, (0, y), (w, 2), [110, 116, 128]);
            }
            if inset > 0 {
                for (at, side) in [
                    ((0, 0), (w, inset)),
                    ((0, h - inset), (w, inset)),
                    ((0, 0), (inset, h)),
                    ((w - inset, 0), (inset, h)),
                ] {
                    fill(&mut still, w, at, side, [255, 0, 255]);
                }
                let (iw, ih) = (w - 2 * inset, h - 2 * inset);
                for (at, side) in [
                    ((inset, inset), (iw, 4)),
                    ((inset, h - inset - 4), (iw, 4)),
                    ((inset, inset), (4, ih)),
                    ((w - inset - 4, inset), (4, ih)),
                ] {
                    fill(&mut still, w, at, side, [0, 255, 0]);
                }
            }
            let ring = (0..buffers).filter_map(|_| Some((from_bgra(&still, size.0, size.1)?, 0))).collect();
            Film { size: (w, h), inset, still, ring, next: 0 }
        }

        pub fn frame(&mut self, n: u64, ms: u64) -> Buffer {
            use objc2_core_video::{
                CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
                CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
            };
            let (w, _) = self.size;
            let i = self.next % self.ring.len();
            self.next += 1;
            let (buffer, bar) = &mut self.ring[i];
            unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags(0)) };
            let stride = CVPixelBufferGetBytesPerRow(buffer);
            let base = CVPixelBufferGetBaseAddress(buffer) as *mut u8;
            let row = |y: usize| unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), w * 4) };
            let (left, top) = (self.inset + 8, self.inset + 8);
            for y in 0..TALL {
                let r = row(top + y);
                for b in 0..64usize {
                    let on = if b < 24 { n >> (23 - b) & 1 } else { ms >> (63 - b) & 1 } == 1;
                    let x = (left + b * BIT) * 4;
                    r[x..x + BIT * 4].fill(if on { 255 } else { 0 });
                }
            }
            // the bar: where it was drawn over, then where it is
            let (from, to) = (self.inset + 60, w - self.inset - 60);
            let x = from + (n as usize * 6) % (to - from - 20);
            for y in top + TALL + 40..top + TALL + 240 {
                let r = row(y);
                let was = *bar * 4;
                r[was..was + 80].copy_from_slice(&self.still[y * w * 4 + was..y * w * 4 + was + 80]);
                r[x * 4..x * 4 + 80].fill(235);
            }
            *bar = x;
            unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags(0)) };
            buffer.clone()
        }
    }
}

/// The window, in a process of its own: told what to do on its standard input.
#[cfg(all(target_os = "macos", feature = "test-hooks"))]
mod window {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::io::BufRead;
    use std::sync::mpsc::{Receiver, channel};

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    use super::draw::Film;

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "QuartzCore", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVDisplayLinkCreateWithActiveCGDisplays(link: *mut *mut c_void) -> i32;
        fn CVDisplayLinkSetOutputCallback(link: *mut c_void, f: Drawn, context: *mut c_void) -> i32;
        fn CVDisplayLinkStart(link: *mut c_void) -> i32;
    }

    type Drawn = extern "C" fn(*mut c_void, *const c_void, *const c_void, u64, *mut u64, *mut c_void) -> i32;

    /// The display is about to draw: a new frame, sixty times a second at most.
    extern "C" fn drawn(
        _: *mut c_void,
        _: *const c_void,
        _: *const c_void,
        _: u64,
        _: *mut u64,
        _: *mut c_void,
    ) -> i32 {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use std::sync::atomic::Ordering::Relaxed;
        let now = lightair_host::clock::now_ns();
        if now - LAST.load(Relaxed) > 12_500_000 {
            LAST.store(now, Relaxed);
            dispatch2::DispatchQueue::main().exec_async(|| {
                STATE.with_borrow_mut(|s| s.as_mut().map(State::tick));
            });
        }
        0
    }

    struct State {
        film: Film,
        n: u64,
        window: Retained<AnyObject>,
        layer: Retained<AnyObject>,
        told: Receiver<String>,
        still: bool,
        high: f64,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    impl State {
        fn tick(&mut self) {
            while let Ok(line) = self.told.try_recv() {
                let words: Vec<&str> = line.split_whitespace().collect();
                let n = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
                unsafe {
                    let frame: CGRect = msg_send![&*self.window, frame];
                    match words.first().copied() {
                        Some("move") => {
                            let o = CGPoint { x: n(1), y: self.high - n(2) - frame.size.height };
                            let _: () = msg_send![&*self.window, setFrameOrigin: o];
                        }
                        Some("size") => {
                            let top = frame.origin.y + frame.size.height;
                            let o = CGPoint { x: frame.origin.x, y: top - n(2) };
                            let r = CGRect { origin: o, size: CGSize { width: n(1), height: n(2) } };
                            let _: () = msg_send![&*self.window, setFrame: r, display: true];
                        }
                        Some("still") => self.still = true,
                        Some("go") => self.still = false,
                        _ => std::process::exit(0),
                    }
                }
            }
            if self.still {
                return;
            }
            self.n += 1;
            let ms = lightair_host::clock::now_ns() / 1_000_000;
            let buffer = self.film.frame(self.n, ms);
            let Some(surface) = lightair_host::buffers::surface_of(&buffer) else { return };
            unsafe {
                let _: () = msg_send![class!(CATransaction), begin];
                let _: () = msg_send![class!(CATransaction), setDisableActions: true];
                let _: () = msg_send![&*self.layer, setContents: surface as *mut AnyObject];
                let _: () = msg_send![class!(CATransaction), commit];
            }
        }
    }

    /// `x y width height inset(px) level`, in points from the main display's top-left corner.
    pub fn run(args: &[String]) {
        let n = |i: usize| args.get(i).and_then(|a| a.parse::<f64>().ok()).unwrap_or(0.0);
        let (x, y, w, h, inset, level) = (n(0), n(1), n(2), n(3), n(4), n(5) as isize);
        let (tell, told) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
            // (its parent has gone)
            let _ = tell.send("close".into());
        });
        unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            // an accessory: no Dock icon, and it doesn't come to the front
            let _: bool = msg_send![&*app, setActivationPolicy: 1isize];
            let main: Retained<AnyObject> = msg_send![class!(NSScreen), mainScreen];
            let screens: Retained<objc2_foundation::NSArray<AnyObject>> = msg_send![class!(NSScreen), screens];
            let first = screens.firstObject().unwrap_or(main);
            let bounds: CGRect = msg_send![&*first, frame];
            let scale: f64 = msg_send![&*first, backingScaleFactor];
            let high = bounds.size.height;
            let frame = CGRect { origin: CGPoint { x, y: high - y - h }, size: CGSize { width: w, height: h } };
            let window: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            let window: Retained<AnyObject> = msg_send![
                window,
                initWithContentRect: frame, styleMask: 0usize, backing: 2usize, defer: false
            ];
            let _: () = msg_send![&*window, setLevel: level];
            let _: () = msg_send![&*window, setIgnoresMouseEvents: true];
            let _: () = msg_send![&*window, setHasShadow: false];
            let view: Retained<AnyObject> = msg_send![&*window, contentView];
            let _: () = msg_send![&*view, setWantsLayer: true];
            // (a layer of its own: AppKit draws the view's)
            let backing: Retained<AnyObject> = msg_send![&*view, layer];
            let layer: Retained<AnyObject> = msg_send![class!(CALayer), layer];
            let _: () = msg_send![&*layer, setOpaque: true];
            let all = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: frame.size };
            let _: () = msg_send![&*layer, setFrame: all];
            let _: () = msg_send![&*layer, setAutoresizingMask: 18u32];
            let _: () = msg_send![&*backing, addSublayer: &*layer];
            let film = Film::new(((w * scale) as u32, (h * scale) as u32), inset as u32, 6);
            let _: () = msg_send![&*window, orderFrontRegardless];
            let id: isize = msg_send![&*window, windowNumber];
            println!("{id} {scale}");
            STATE.set(Some(State { film, n: 0, window, layer, told, still: false, high }));
            let mut link = std::ptr::null_mut();
            CVDisplayLinkCreateWithActiveCGDisplays(&mut link);
            CVDisplayLinkSetOutputCallback(link, drawn, std::ptr::null_mut());
            CVDisplayLinkStart(link);
            let _: () = msg_send![&*app, run];
        }
    }
}

#[cfg(all(target_os = "macos", feature = "test-hooks"))]
mod record {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use lightair_capture::Rect;
    use lightair_capture::screen::{self, Area, Target};
    use lightair_host::clock::now_ns;
    use lightair_host::quick_picture::{Hub, Taken};
    use lightair_host::quick_sound::{SoundFeed, SoundFrom, feed};
    use lightair_host::quick_take::{Bubble, Camera, CameraFrom, Mic, QuickTake, Setup, State, running};
    use lightair_platform::input::{Event, modifiers, scripted};

    struct Window {
        child: Child,
        told: ChildStdin,
        id: u32,
        scale: f64,
    }

    impl Window {
        fn open(at: (f64, f64, f64, f64), inset: u32, level: i32) -> Window {
            let args = [at.0, at.1, at.2, at.3, inset as f64, level as f64].map(|v| v.to_string());
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("window")
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let mut words = line.split_whitespace();
            let id = words.next().unwrap().parse().unwrap();
            let scale = words.next().unwrap().parse().unwrap();
            let told = child.stdin.take().unwrap();
            Window { child, told, id, scale }
        }

        fn tell(&mut self, what: &str) {
            let _ = writeln!(self.told, "{what}");
            let _ = self.told.flush();
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A made-up device: silence but for 10 ms of `tone` at every whole second of the host clock, on a
    /// clock of its own that's `ppm` fast; nothing while `off`.
    fn tone(
        mut into: SoundFeed,
        tone: f64,
        rate: u32,
        channels: usize,
        ppm: f64,
        off: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
    ) {
        std::thread::spawn(move || {
            let began = now_ns();
            let real = rate as f64 * (1.0 + ppm / 1e6);
            let (mut n, block) = (0u64, 512usize);
            let ns_of = |n: u64| began + (n as f64 * 1e9 / real) as u64;
            let mut out = vec![0f32; block * channels];
            while !stop.load(Ordering::Relaxed) {
                for i in 0..block {
                    let t = ns_of(n + i as u64) % 1_000_000_000;
                    let s =
                        if t < 10_000_000 { (t as f64 / 1e9 * tone * std::f64::consts::TAU).cos() * 0.5 } else { 0.0 };
                    out[i * channels..(i + 1) * channels].fill(s as f32);
                }
                // (a block is handed over once it's all been "captured")
                let due = ns_of(n + block as u64);
                std::thread::sleep(Duration::from_nanos(due.saturating_sub(now_ns())));
                if !off.load(Ordering::Relaxed) {
                    into.push(&out, channels as u32, rate, ns_of(n) as i64);
                }
                n += block as u64;
            }
        });
    }

    /// Made-up pictures, `fps` a second: a camera's, or a screen's.
    fn film(hub: Arc<Hub>, size: (u32, u32), fps: u64, stop: Arc<AtomicBool>) {
        std::thread::spawn(move || {
            let mut film = super::draw::Film::new(size, 0, 24);
            let began = Instant::now();
            let mut n = 0u64;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                let ns = now_ns();
                let content = Rect { x: 0.0, y: 0.0, width: size.0 as f64, height: size.1 as f64 };
                let buffer = film.frame(n, ns / 1_000_000);
                hub.give(Taken { buffer, ns: ns as i64, size, content });
                std::thread::sleep(
                    (began + Duration::from_nanos(n * 1_000_000_000 / fps)).saturating_duration_since(Instant::now()),
                );
            }
        });
    }

    fn cpu() -> f64 {
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
        let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        s(u.ru_utime) + s(u.ru_stime)
    }

    fn until(take: &QuickTake, what: &str, done: impl Fn(&State) -> bool) -> Duration {
        let from = Instant::now();
        loop {
            let s = take.status();
            if done(&s.state) {
                return from.elapsed();
            }
            if matches!(s.state, State::Failed(_)) || from.elapsed() > Duration::from_secs(20) {
                println!("waiting for {what}: {:?} {:?}", s.state, s.wrong);
                std::process::exit(1);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn run(args: &[String]) {
        tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_writer(std::io::stderr).init();
        if !scripted::on() {
            eprintln!("LIGHTAIR_TEST_INPUT=1 is needed: the pointer and keys here are made up");
            std::process::exit(2);
        }
        if !screen::access() {
            eprintln!("screen recording isn't allowed for this program");
            std::process::exit(3);
        }
        let opts: HashMap<&str, &str> = args.iter().filter_map(|a| a.split_once('=')).collect();
        let num = |k: &str, d: f64| opts.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
        let on = |k: &str| opts.get(k).is_some_and(|v| *v == "1");
        let out = std::path::PathBuf::from(opts.get("out").expect("out="));
        let at = (num("x", 60.0), num("y", 80.0), num("w", 800.0), num("h", 500.0));
        let area = opts.get("target") == Some(&"area");
        let inset = if area { 40 } else { 0 };
        // (an area: over everything, so only it is there)
        let fed = opts.get("target") == Some(&"film");
        let mut window = (!fed).then(|| Window::open(at, inset, if area { 1100 } else { 3 }));
        std::thread::sleep(Duration::from_millis(400));
        let main = screen::displays().into_iter().find(|d| d.main).expect("a main display");
        let target = if area && let Some(window) = &window {
            let px = |v: f64| (v * window.scale) as u32;
            Target::Area(Area {
                display: main.uuid,
                x: px(at.0) + inset,
                y: px(at.1) + inset,
                width: px(at.2) - 2 * inset,
                height: px(at.3) - 2 * inset,
            })
        } else if let Some(window) = &window {
            Target::Window(window.id)
        } else {
            // (never captured: its pictures are a film's)
            Target::Display(main.uuid)
        };
        println!("target {target:?} at {:?}", screen::place(&target));
        if on("hidden") {
            own_window(Rect { x: 100.0, y: 100.0, width: 0.0, height: 0.0 }, true);
        }
        let (stop, off) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let takes = num("takes", 1.0) as usize;
        let mut all = Vec::new();
        for _ in 0..takes {
            let mut setup = Setup::new(out.clone(), target.clone());
            if fed {
                let hub = Arc::new(Hub::default());
                film(hub.clone(), (num("fw", 1920.0) as u32, num("fh", 1200.0) as u32), 60, stop.clone());
                setup.fed_screen = Some(hub);
            }
            if on("sound") {
                let (a, fed) = feed();
                tone(a, 1000.0, 44_100, 1, num("ppm", 200.0), off.clone(), stop.clone());
                setup.mic = Some(Mic(SoundFrom::Fed(fed)));
                let (b, fed) = feed();
                tone(b, 2000.0, 48_000, 2, -num("ppm", 200.0), Arc::default(), stop.clone());
                setup.fed_system_sound = Some(SoundFrom::Fed(fed));
            }
            if on("camera") {
                let hub = Arc::new(Hub::default());
                film(hub.clone(), (1280, 720), 30, stop.clone());
                let from = CameraFrom::Fed(hub, 30);
                setup.camera = Some(Camera { from, height: None, bubble: Bubble::default(), effects: Vec::new() });
            }
            all.push(QuickTake::ready(setup));
        }
        for t in &all {
            println!("ready after {:?}", until(t, "ready", |s| *s == State::Ready));
        }
        // (a countdown)
        std::thread::sleep(Duration::from_millis(num("count", 1000.0) as u64));
        println!("running before: {}", running());
        let (began, used) = (Instant::now(), cpu());
        for t in &all {
            t.start().unwrap();
        }
        let secs = num("secs", 10.0);
        let mut steps: Vec<(f64, String)> = opts
            .get("script")
            .map(|s| s.split(';').filter_map(|s| s.trim().split_once(' ')).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|(t, what)| (t.parse().expect("a time"), what.to_string()))
            .collect();
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut peak = 0u64;
        for (t, what) in steps {
            std::thread::sleep((began + Duration::from_secs_f64(t)).saturating_duration_since(Instant::now()));
            step(&what, &all[0], &mut window, &off);
        }
        while began.elapsed().as_secs_f64() < secs
            && !matches!(all[0].status().state, State::Done(_) | State::Discarded | State::Failed(_))
        {
            std::thread::sleep(Duration::from_millis(100));
            peak = peak.max(resident());
        }
        let wall = began.elapsed().as_secs_f64();
        println!(
            "cpu {:.1}% of a core, memory {} MB, running: {}",
            (cpu() - used) / wall * 100.0,
            peak >> 20,
            running()
        );
        for t in &all {
            t.stop();
        }
        for t in &all {
            let took = until(t, "done", |s| matches!(s, State::Done(_) | State::Discarded));
            let s = t.status();
            println!(
                "finished in {took:?}; first frame {:?}; elapsed {:?}; wrong {:?}",
                s.first_frame, s.elapsed, s.wrong
            );
            for p in &s.parts {
                println!("  {p:?}");
            }
            println!("  {:?}", s.state);
            if let State::Done(f) = s.state {
                println!("FOLDER {}", f.folder.display());
            }
        }
        println!("running after: {}", running());
        stop.store(true, Ordering::Relaxed);
    }

    /// A window of this program's own, red, over the middle of `at`: the recorder leaves it out.
    /// `hidden`: made and put away again, as Lightair's main window is when it's closed.
    fn own_window(at: Rect, hidden: bool) {
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            let _: bool = msg_send![&*app, setActivationPolicy: 1isize];
            let screens: Retained<objc2_foundation::NSArray<AnyObject>> = msg_send![class!(NSScreen), screens];
            let bounds: CGRect = msg_send![&*screens.firstObject().expect("a screen"), frame];
            let size = CGSize { width: 200.0, height: 120.0 };
            let origin = CGPoint { x: at.x + 200.0, y: bounds.size.height - at.y - 200.0 - size.height };
            let window: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            let window: Retained<AnyObject> = msg_send![
                window,
                initWithContentRect: CGRect { origin, size }, styleMask: 0usize, backing: 2usize, defer: false
            ];
            let red: Retained<AnyObject> = msg_send![class!(NSColor), redColor];
            let _: () = msg_send![&*window, setBackgroundColor: &*red];
            let _: () = msg_send![&*window, setLevel: 1101isize];
            let _: () = msg_send![&*window, setIgnoresMouseEvents: true];
            let _: () = msg_send![&*window, orderFrontRegardless];
            let _: () = msg_send![&*window, display];
            let _: () = msg_send![class!(CATransaction), flush];
            let id: isize = msg_send![&*window, windowNumber];
            println!("own window at {:?}", screen::place(&Target::Window(id as u32)));
            if hidden {
                let _: () = msg_send![&*window, orderOut: std::ptr::null::<AnyObject>()];
                let _: () = msg_send![class!(CATransaction), flush];
            }
            // (it stays until the program ends)
            let _ = Retained::into_raw(window);
        }
    }

    /// `own` (a window of the recorder's own, over the target), `pause`, `resume`, `restart`, `start`, `discard`, `stop`, `mic-off`, `mic-on`, `click <x> <y>`
    /// (points in the target, wherever that is now), `key <code>`, `status`, and for the window `move`,
    /// `size`, `still`, `go`, `close`.
    fn step(what: &str, take: &QuickTake, window: &mut Option<Window>, off: &AtomicBool) {
        let words: Vec<&str> = what.split_whitespace().collect();
        let n = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.0);
        match words[0] {
            "own" => {
                if let Some(p) = window.as_ref().and_then(|w| screen::place(&Target::Window(w.id))) {
                    own_window(p, false);
                }
            }
            "pause" => take.pause(),
            "resume" => take.resume(),
            "restart" => {
                take.restart();
                std::thread::sleep(Duration::from_millis(20));
                println!("ready again after {:?}", until(take, "ready", |s| *s == State::Ready));
            }
            "start" => take.start().unwrap(),
            "discard" => take.discard(),
            "stop" => take.stop(),
            "mic-off" => off.store(true, Ordering::Relaxed),
            "mic-on" => off.store(false, Ordering::Relaxed),
            "status" => println!("{:?}", take.status()),
            "click" => {
                let place = |w: &Window| screen::place(&Target::Window(w.id));
                let Some(p) = window.as_ref().and_then(place) else { return };
                let (x, y) = (p.x as f32 + n(1), p.y as f32 + n(2));
                scripted::send(Event::Move { x, y });
                std::thread::sleep(Duration::from_millis(30));
                scripted::send(Event::Down { button: 0, x, y });
                std::thread::sleep(Duration::from_millis(40));
                scripted::send(Event::Up { button: 0, x, y });
            }
            "key" => scripted::send(Event::KeyDown { code: n(1) as u16, modifiers: modifiers::SHIFT }),
            _ => {
                if let Some(w) = window {
                    w.tell(what);
                }
            }
        }
    }

    /// Memory in use now (bytes), as Activity Monitor counts it.
    fn resident() -> u64 {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast(),
            )
        };
        if r == 0 { info.ri_phys_footprint } else { 0 }
    }
}
