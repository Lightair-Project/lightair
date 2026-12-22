//! Lightair's clock: the host's monotonic clock in nanoseconds (`mach_absolute_time` on macOS,
//! the performance counter on Windows, `CLOCK_MONOTONIC` elsewhere), which captures, decoders,
//! the mixer and the encoders all stamp with.

use std::time::{Duration, Instant};

/// Nanoseconds on the host clock.
pub fn now_ns() -> u64 {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn mach_absolute_time() -> u64;
            fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
        }
        static BASE: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
        let (n, d) = *BASE.get_or_init(|| {
            let mut i = [0u32; 2];
            // SAFETY: `i` is a valid place for the timebase.
            unsafe { mach_timebase_info(&mut i) };
            (i[0].max(1), i[1].max(1))
        });
        // SAFETY: no arguments; always safe to call.
        (unsafe { mach_absolute_time() } as u128 * n as u128 / d as u128) as u64
    }
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn QueryPerformanceCounter(count: *mut i64) -> i32;
            fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
        }
        static FREQUENCY: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
        let frequency = *FREQUENCY.get_or_init(|| {
            let mut f = 0;
            // SAFETY: `f` is a valid place for the frequency.
            unsafe { QueryPerformanceFrequency(&mut f) };
            f.max(1)
        });
        let mut count = 0;
        // SAFETY: `count` is a valid place for the counter.
        unsafe { QueryPerformanceCounter(&mut count) };
        (count.max(0) as i128 * 1_000_000_000 / frequency as i128) as u64
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

/// The clock and [`Instant`]'s at one moment, read once as close together as they come: the two run
/// alike, and reading them apart each time would put a pause between them into a time.
fn moment() -> (Instant, i64) {
    static MOMENT: std::sync::OnceLock<(Instant, i64)> = std::sync::OnceLock::new();
    *MOMENT.get_or_init(|| {
        let read = || {
            let (a, ns, b) = (Instant::now(), now_ns() as i64, Instant::now());
            (b - a, a + (b - a) / 2, ns)
        };
        let closest = (0..32).map(|_| read()).min_by_key(|r| r.0);
        closest.map_or_else(|| (Instant::now(), now_ns() as i64), |(_, at, ns)| (at, ns))
    })
}

/// `at` on the clock (ns).
pub fn ns_of(at: Instant) -> i64 {
    let (began, ns) = moment();
    match at.checked_duration_since(began) {
        Some(after) => ns + after.as_nanos() as i64,
        None => ns - began.duration_since(at).as_nanos() as i64,
    }
}

/// The clock's `ns` as an [`Instant`].
pub fn instant_of(ns: i64) -> Instant {
    let (began, then) = moment();
    let apart = Duration::from_nanos((ns - then).unsigned_abs());
    if ns >= then { began + apart } else { began.checked_sub(apart).unwrap_or(began) }
}
