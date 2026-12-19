//! Renders a composition folder's frames to PNGs, checks that they come out the same in another
//! order, and says how fast. Copy the built example into a Lightair.app bundle's MacOS folder
//! (beside `lightair`, so Chromium's framework and helpers are found) and run it from there:
//!
//! ```sh
//! cargo build -p lightair-compose --example render_frames
//! cp target/debug/examples/render_frames target/debug/Lightair.app/Contents/MacOS/
//! target/debug/Lightair.app/Contents/MacOS/render_frames <folder> [--out DIR] [--frames N]
//!     [--size WxH] [--pages 1,2,4] [--depth N] [--values '{"title":"Hi"}'] [--no-check] [--no-fresh] [--plain]
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

fn hash(bytes: &[u8]) -> u64 {
    // FNV-1a over 8-byte words: enough to tell frames apart, quick
    let mut h: u64 = 0xcbf29ce484222325;
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words {
        h ^= u64::from_le_bytes(*w);
        h = h.wrapping_mul(0x100000001b3);
    }
    for &b in rest {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Pixels not fully transparent.
fn coverage(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count()
}

fn write_png(path: &std::path::Path, f: &lightair_compose::Frame) {
    let file = std::fs::File::create(path).expect("png file");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), f.size.0, f.size.1);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    // premultiplied to straight alpha, as PNG holds it
    let mut straight = f.rgba.to_vec();
    for p in straight.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    enc.write_header().expect("png header").write_image_data(&straight).expect("png data");
}

struct Args {
    folder: std::path::PathBuf,
    out: Option<std::path::PathBuf>,
    frames: Option<usize>,
    size: Option<(u32, u32)>,
    pages: Vec<usize>,
    depth: usize,
    values: BTreeMap<String, serde_json::Value>,
    check: bool,
    fresh: bool,
}

fn args() -> Args {
    let mut a = std::env::args().skip(1);
    let mut out = Args {
        folder: Default::default(),
        out: None,
        frames: None,
        size: None,
        pages: vec![1],
        depth: 3,
        values: BTreeMap::new(),
        check: true,
        fresh: true,
    };
    while let Some(x) = a.next() {
        match x.as_str() {
            "--out" => out.out = a.next().map(Into::into),
            "--frames" => out.frames = a.next().and_then(|v| v.parse().ok()),
            "--size" => {
                out.size = a.next().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
            }
            "--pages" => out.pages = a.next().unwrap_or_default().split(',').filter_map(|p| p.parse().ok()).collect(),
            "--depth" => out.depth = a.next().and_then(|v| v.parse().ok()).unwrap_or(3),
            "--values" => out.values = a.next().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            "--no-check" => out.check = false,
            "--no-fresh" => out.fresh = false,
            "--plain" => {}
            _ => out.folder = x.into(),
        }
    }
    out
}

fn main() {
    if let Some(code) = lightair_web::helper_main() {
        std::process::exit(code);
    }
    lightair_web::preload();
    tracing_subscriber_init();
    let args = args();
    // --plain: Chromium as the app runs it (no deterministic switches), as the Editor's preview
    if !std::env::args().any(|a| a == "--plain") {
        lightair_web::set_deterministic();
    }
    lightair_web::set_profile_dir(std::env::temp_dir().join(format!("lightair-compose-{}", std::process::id())));
    if !lightair_web::available() {
        eprintln!("run from inside Lightair.app/Contents/MacOS");
        std::process::exit(2);
    }
    let comp = match lightair_compose::composition::open(&args.folder) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}: {e}", args.folder.display());
            std::process::exit(2);
        }
    };
    let folder = if args.folder.is_dir() { args.folder.clone() } else { args.folder.parent().unwrap().to_path_buf() };
    let mut spec = lightair_compose::Spec::new(folder, (comp.width, comp.height));
    spec.index = comp.index.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("index.html".into());
    spec.fps = comp.fps;
    spec.values = args.values.clone();
    spec.fresh = args.fresh;
    let size = args.size.unwrap_or((comp.width, comp.height));
    let fps = comp.fps.0 as f64 / comp.fps.1.max(1) as f64;
    let done = Arc::new(AtomicBool::new(false));
    let d = done.clone();
    let worker = std::thread::spawn(move || {
        let code = run(&args, &spec, size, fps, comp.duration_s);
        d.store(true, Ordering::Relaxed);
        code
    });
    lightair_compose::pump_until(|| done.load(Ordering::Relaxed));
    let code = worker.join().unwrap_or(1);
    // let Chromium close its pages
    let t = Instant::now();
    lightair_compose::pump_until(|| t.elapsed().as_millis() > 300);
    std::process::exit(code);
}

fn tracing_subscriber_init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
}

fn run(args: &Args, spec: &lightair_compose::Spec, size: (u32, u32), fps: f64, duration: f64) -> i32 {
    let mut first: Vec<u64> = Vec::new();
    let mut first_cover: Vec<usize> = Vec::new();
    let mut times: Vec<f64> = Vec::new();
    let mut code = 0;
    for (round, &pages) in args.pages.iter().enumerate() {
        let opened = Instant::now();
        let mut r = match lightair_compose::Renderer::open(spec, size, pages) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        r.set_depth(args.depth);
        let info = match r.info() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for w in &info.warnings {
            eprintln!("warning: {w}");
        }
        if times.is_empty() {
            let length = if duration > 0.0 { duration } else { info.duration };
            let n = args.frames.unwrap_or(((length * fps).round() as usize).max(1));
            // exact times from the frame index
            times = (0..n).map(|i| i as f64 * spec.fps.1 as f64 / spec.fps.0 as f64).collect();
            eprintln!(
                "{} frames of {:.2} s at {fps:.3} fps, {}x{}; loaded in {:?}",
                n,
                length,
                size.0,
                size.1,
                opened.elapsed()
            );
        }
        // warm up: the first frame of each page
        r.frames(&times[..pages.min(times.len())], |_, _| true);
        let start = Instant::now();
        let mut hashes = vec![0u64; times.len()];
        let mut covers = vec![0usize; times.len()];
        let mut failed = 0;
        r.frames(&times, |i, f| {
            match f {
                Ok(f) => {
                    hashes[i] = hash(&f.rgba);
                    covers[i] = coverage(&f.rgba);
                    if round == 0
                        && let Some(dir) = &args.out
                    {
                        let _ = std::fs::create_dir_all(dir);
                        write_png(&dir.join(format!("frame-{i:05}.png")), &f);
                    }
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("{e}");
                }
            }
            true
        });
        let took = start.elapsed();
        let (paints, begins, waited, handling) = r.stats();
        eprintln!(
            "  {paints} paints, {begins} begin frames in all; {:.1} ms from a begin frame to its paint, {:.2} ms handling a paint",
            waited.as_secs_f64() * 1000.0 / paints.max(1) as f64,
            handling.as_secs_f64() * 1000.0 / paints.max(1) as f64
        );
        eprintln!(
            "{pages} page(s), depth {}: {} frames in {:?}: {:.1} ms a frame, {:.1} fps{}",
            args.depth,
            times.len(),
            took,
            took.as_secs_f64() * 1000.0 / times.len() as f64,
            times.len() as f64 / took.as_secs_f64(),
            if args.out.is_some() && round == 0 { " (with PNGs written)" } else { "" }
        );
        if failed > 0 {
            code = 1;
        }
        if first.is_empty() {
            first = hashes;
            first_cover = covers;
        } else {
            let differ = (0..times.len()).filter(|&i| first[i] != hashes[i]).count();
            eprintln!(
                "  same frames as the first run: {}",
                if differ == 0 { "all".to_string() } else { format!("{differ} differ") }
            );
            if differ > 0 {
                code = 1;
            }
        }
    }
    if args.check && !first.is_empty() {
        // a fresh page, the frames backwards then scattered
        let r = lightair_compose::Renderer::open(spec, size, 1).expect("renderer");
        let n = times.len();
        let mut order: Vec<usize> = (0..n).rev().collect();
        order.extend((0..n).map(|i| (i * 37) % n));
        let mut differ = Vec::new();
        let start = Instant::now();
        for &i in &order {
            match r.frame(times[i]) {
                Ok(f) if hash(&f.rgba) == first[i] => {}
                Ok(f) => {
                    if let Some(dir) = &args.out {
                        write_png(&dir.join(format!("differs-{i:05}.png")), &f);
                    }
                    let c = coverage(&f.rgba);
                    if c != first_cover[i] {
                        eprintln!("  frame {i}: {} pixels drawn the first time, {c} now", first_cover[i]);
                    }
                    differ.push(i)
                }
                Err(e) => {
                    eprintln!("{e}");
                    differ.push(i)
                }
            }
        }
        eprintln!(
            "check: {} frames again in a fresh page, backwards and scattered ({:.1} ms a frame): {}",
            order.len(),
            start.elapsed().as_secs_f64() * 1000.0 / order.len() as f64,
            if differ.is_empty() {
                "all identical".to_string()
            } else {
                format!("{} differ, first {:?}", differ.len(), &differ[..differ.len().min(10)])
            }
        );
        if !differ.is_empty() {
            code = 1;
        }
    }
    code
}
