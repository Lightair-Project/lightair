//! Spike: does a stepped page ([`lightair_web::Page::open_stepped`]) paint frame-exact pictures,
//! in any order, and how fast? Copy the built example into a Lightair.app bundle's MacOS folder
//! (beside `lightair`, so Chromium's framework and helpers are found) and run it from there:
//!
//! ```sh
//! cargo build -p lightair-web --example step_frames
//! cp target/debug/examples/step_frames target/debug/Lightair.app/Contents/MacOS/
//! target/debug/Lightair.app/Contents/MacOS/step_frames [frames] [width] [height]
//! ```

use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><html><head><style>
html,body{margin:0;width:100%;height:100%;overflow:hidden;font-family:Helvetica,Arial,sans-serif}
#box{position:absolute;left:0;top:40%;width:20%;height:20%;background:#fff;border-radius:24px;animation:slide 4s linear infinite}
@keyframes slide{from{transform:translateX(0) rotate(0deg)}to{transform:translateX(400%) rotate(360deg)}}
#t{position:absolute;left:5%;top:5%;font-size:120px;color:#fff;text-shadow:0 4px 20px #000}
#probe{position:absolute;left:0;top:0;width:8px;height:8px}
</style></head><body><div id="probe"></div><div id="box"></div><div id="t">0</div><script>
window.__seek = function(n, fps){
  var t = n / fps;
  document.getElementById('probe').style.background = 'rgb(' + (n % 256) + ',' + ((n * 7) % 256) + ',' + ((n * 13) % 256) + ')';
  document.body.style.background = 'hsl(' + ((n * 3) % 360) + ',60%,35%)';
  document.getElementById('t').textContent = 'Frame ' + n;
  document.getAnimations().forEach(function(a){ a.pause(); a.currentTime = t * 1000; });
  document.fonts.ready.then(function(){
    requestAnimationFrame(function(){ console.log('\u0001lightair:drawn:' + n); });
    console.log('\u0001lightair:ready:' + n);
  });
};
console.log('\u0001lightair:loaded');
</script></body></html>"#;

struct Shared {
    messages: Vec<String>,
    /// (paints so far, the probe pixel's BGRA, a hash of the whole frame)
    paints: u64,
    probe: [u8; 4],
    hash: u64,
}

fn hash(bytes: &[u8]) -> u64 {
    // FNV-1a, enough to tell frames apart
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn pump_until(shared: &Arc<Mutex<Shared>>, timeout: Duration, mut done: impl FnMut(&Shared) -> bool) -> bool {
    let start = Instant::now();
    loop {
        lightair_web::pump();
        if done(&shared.lock()) {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(lightair_web::next_pump().min(Duration::from_micros(500)));
    }
}

fn main() {
    if let Some(code) = lightair_web::helper_main() {
        std::process::exit(code);
    }
    lightair_web::preload();
    let args: Vec<u32> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let frames = *args.first().unwrap_or(&120);
    let (width, height) = (*args.get(1).unwrap_or(&1920), *args.get(2).unwrap_or(&1080));
    let fps = 30.0;
    if std::env::var("STEP_PLAIN").is_err() {
        lightair_web::set_deterministic();
    }
    lightair_web::set_profile_dir(std::env::temp_dir().join(format!("lightair-step-{}", std::process::id())));
    assert!(lightair_web::available(), "run from inside Lightair.app/Contents/MacOS");

    let shared = Arc::new(Mutex::new(Shared { messages: Vec::new(), paints: 0, probe: [0; 4], hash: 0 }));
    let s = shared.clone();
    let sink: lightair_web::FrameSink = Arc::new(move |bgra, w, _h| {
        let mut s = s.lock();
        s.paints += 1;
        s.probe.copy_from_slice(&bgra[(2 * w as usize + 2) * 4..(2 * w as usize + 2) * 4 + 4]);
        s.hash = hash(bgra);
    });
    let s = shared.clone();
    let messages: lightair_web::MessageSink = Arc::new(move |m| s.lock().messages.push(m));
    let audio: lightair_web::AudioSink = Arc::new(|_, _| {});
    let url = format!("data:text/html;base64,{}", base64(PAGE.as_bytes()));
    let options = lightair_web::PageOptions { url, width, height, fps: 60, zoom: 1.0, css: String::new(), allow: None };
    let page = lightair_web::Page::open_stepped(options, sink, audio, messages);

    let t0 = Instant::now();
    assert!(
        pump_until(&shared, Duration::from_secs(20), |s| s.messages.iter().any(|m| m == "loaded")),
        "the page never loaded"
    );
    eprintln!("loaded in {:?}", t0.elapsed());

    // one frame: seek, wait for ready, begin a frame, wait for its paint; then how many paints
    // it took for the probe to show this frame
    let render = |n: u32| -> (u64, u32, Duration) {
        let start = Instant::now();
        let want = [((n * 13) % 256) as u8, ((n * 7) % 256) as u8, (n % 256) as u8, 255];
        let tag = format!("ready:{n}");
        shared.lock().messages.clear();
        page.eval(&format!("__seek({n},{fps})"));
        assert!(
            pump_until(&shared, Duration::from_secs(10), |s| s.messages.contains(&tag)),
            "frame {n} never got ready"
        );
        let drawn = format!("drawn:{n}");
        // begin frames until the page's own frame has run (its rAF), then one more: the paint of
        // that one carries it (the display draws what the page handed over before it)
        for tries in 1..=8 {
            let seen = shared.lock().messages.contains(&drawn);
            let before = shared.lock().paints;
            page.repaint();
            page.begin_frame();
            if !pump_until(&shared, Duration::from_secs(5), |s| s.paints > before) {
                eprintln!("frame {n}: no paint after begin frame {tries}");
                continue;
            }
            if !seen {
                continue;
            }
            let s = shared.lock();
            if s.probe == want {
                return (s.hash, tries, start.elapsed());
            }
            eprintln!("frame {n}: the paint after the drawn one shows another frame (try {tries})");
        }
        (0, 0, start.elapsed())
    };

    let mut first = Vec::new();
    let mut late = 0;
    let mut missed = 0;
    let start = Instant::now();
    for n in 0..frames {
        let (h, tries, _) = render(n);
        if tries == 0 {
            missed += 1;
        } else if tries > 2 {
            if std::env::var("STEP_TRIES").is_ok() {
                eprintln!("frame {n}: {tries} begin frames");
            }
            late += 1;
        }
        first.push(h);
        if std::env::var("STEP_COUNT").is_ok() {
            let p = shared.lock().paints;
            pump_until(&shared, Duration::from_millis(40), |_| false);
            let extra = shared.lock().paints - p;
            if extra > 0 {
                eprintln!("frame {n}: {extra} more paints after it");
            }
        }
    }
    let took = start.elapsed();
    eprintln!(
        "{frames} frames at {width}x{height} in order: {:?} ({:.1} ms a frame, {:.1} fps); exact on the first paint {} , late {late}, missed {missed}",
        took,
        took.as_secs_f64() * 1000.0 / frames as f64,
        frames as f64 / took.as_secs_f64(),
        frames - late - missed
    );

    // the same frames again, backwards and scattered: the same pixels?
    let mut order: Vec<u32> = (0..frames).rev().collect();
    order.extend((0..frames).map(|i| (i * 37) % frames));
    let mut differ = Vec::new();
    for &n in &order {
        let (h, tries, _) = render(n);
        if tries == 0 || h != first[n as usize] {
            differ.push(n);
        }
    }
    eprintln!(
        "{} frames rendered again out of order: {} differ {:?}",
        order.len(),
        differ.len(),
        &differ[..differ.len().min(20)]
    );
    drop(page);
    pump_until(&shared, Duration::from_millis(300), |_| false);
    std::process::exit(if missed == 0 && differ.is_empty() { 0 } else { 1 });
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
