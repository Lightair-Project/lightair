//! The multitrack files' sound beside the videos': the same moments, however often it's paused.

use super::*;

#[test]
fn sound_files_stay_with_the_videos_through_many_pauses() {
    const MS: u64 = 1_000_000;
    let block = 512.0 * 1e9 / 48_000.0;
    let from = 1_000 * MS;
    // forty pauses, none as long as another, nor whole blocks
    let mut events = Vec::new();
    let mut at = from;
    for n in 0..40u64 {
        at += (333 + 17 * n) * MS;
        events.push((true, at));
        at += (217 + 7 * n) * MS;
        events.push((false, at));
    }
    let end = at + 500 * MS;
    // how far into the videos `ts` is, their pauses left out
    let videos = |ts: u64| {
        let gone: u64 = events.chunks(2).map(|p| p[1].1.min(ts).saturating_sub(p[0].1)).sum();
        ts as f64 - from as f64 - gone as f64
    };
    let mut times = StemsTimes::new(from);
    let mut told = events.iter().peekable();
    let mut kept = 0.0;
    for n in 0.. {
        let ts = 900 * MS + (n as f64 * block) as u64;
        if ts >= end {
            break;
        }
        // (a block is mixed a moment after what it's of: what the person did by then is known)
        let now = ts + (PRIME as f64 * 1e9 / 48_000.0) as u64;
        while let Some((pause, at)) = told.next_if(|e| e.1 <= now) {
            times.pause(*pause, *at);
        }
        if times.takes(ts, block) {
            let apart = videos(ts) - kept;
            assert!(apart.abs() <= block, "{:.1} ms apart at {} ms", apart / 1e6, ts / MS);
            kept += block;
        }
    }
    assert!((videos(end) - kept).abs() <= 2.0 * block, "as long as the videos: {kept} of {}", videos(end));
}
