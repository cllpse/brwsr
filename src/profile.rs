//! `BRWSR_PROFILE=1`: once a second, prints where GPUI's main thread's CPU
//! time went (applying what CEF's handlers reported, importing frames, GPUI)
//! and how CEF's frame buffers behave, to stderr.

use std::{
    cell::RefCell,
    sync::LazyLock,
    time::{Duration, Instant},
};

static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("BRWSR_PROFILE").is_some());

fn enabled() -> bool {
    *ENABLED
}

#[derive(Clone, Copy)]
pub enum Counter {
    /// Applying a batch of CEF handlers' changes (see `client::start_inbox`).
    Pump,
    /// Wrapping CEF's dmabuf as a texture.
    Import,
    /// Recording and submitting a frame copy (`BRWSR_COPY_FRAMES`).
    Submit,
    /// Web view renders (count only).
    Render,
    /// Frames shown through the page's subsurface (count only).
    Present,
}

const COUNTERS: usize = 5;

struct Stats {
    since: Instant,
    cpu_at_start: Duration,
    counts: [u32; COUNTERS],
    times: [Duration; COUNTERS],
    reuse_min: u64,
    pool_max: usize,
}

impl Stats {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            cpu_at_start: thread_cpu(),
            counts: [0; COUNTERS],
            times: [Duration::ZERO; COUNTERS],
            reuse_min: u64::MAX,
            pool_max: 0,
        }
    }
}

thread_local! {
    static STATS: RefCell<Option<Stats>> = const { RefCell::new(None) };
}

fn with_stats(f: impl FnOnce(&mut Stats)) {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|stats| f(stats.get_or_insert_with(Stats::new)));
}

/// CPU time this thread has used.
pub fn thread_cpu() -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

pub fn add(counter: Counter, cpu: Duration) {
    with_stats(|s| {
        s.counts[counter as usize] += 1;
        s.times[counter as usize] += cpu;
    });
}

/// Measures `f`'s CPU time into `counter`.
pub fn measure<T>(counter: Counter, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let start = thread_cpu();
    let result = f();
    add(counter, thread_cpu().saturating_sub(start));
    result
}

/// A frame arrived in a buffer last used `distance` frames ago, from a pool
/// of `pool` buffers.
pub fn buffer_reuse(distance: u64, pool: usize) {
    with_stats(|s| {
        s.reuse_min = s.reuse_min.min(distance);
        s.pool_max = s.pool_max.max(pool);
    });
}

/// Prints and resets the stats once a second has passed.
pub fn report() {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|slot| {
        let Some(s) = slot.as_ref() else { return };
        let elapsed = s.since.elapsed();
        if elapsed < Duration::from_secs(1) {
            return;
        }
        let secs = elapsed.as_secs_f64();
        let ms = |c: Counter| s.times[c as usize].as_secs_f64() * 1000. / secs;
        let count = |c: Counter| s.counts[c as usize];
        let total = (thread_cpu() - s.cpu_at_start).as_secs_f64() * 1000. / secs;
        let inbox = ms(Counter::Pump);
        eprintln!(
            "profile: main thread {total:5.1} ms/s = cef changes {inbox:5.1} (import {:4.1}, copy submit {:4.1}) + other/gpui {:5.1} | batches {} paints {} renders {} subsurface {} | buffers {} reused after >= {} frames",
            ms(Counter::Import),
            ms(Counter::Submit),
            total - inbox,
            count(Counter::Pump),
            count(Counter::Import),
            count(Counter::Render),
            count(Counter::Present),
            s.pool_max,
            s.reuse_min,
        );
        *slot = None;
    });
}
