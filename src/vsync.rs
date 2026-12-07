//! Keeps Chromium's frames in step with the display.
//!
//! Off screen, Chromium draws on a timer of its own, ticking at the
//! windowless frame rate from the moment the rate was last set. Its frames
//! reach the compositor at about the same point of every refresh (the timer
//! and the display run at nearly the same rate), and that point, wherever
//! the rate happened to be set, decides how long they wait to be shown.
//! While a page animates, Hyprland shows a frame at the second vblank after
//! its commit: committed just after a vblank, it waits two refreshes (12 ms
//! at 165 Hz); just before one, one refresh. But the closer to the vblank,
//! the likelier a frame running a little late misses it, and the next frame
//! replaces it (the one before shows twice).
//!
//! So commits are aimed at `LEAD` before a vblank, and kept between
//! `LEAD_MIN` and `LEAD_MAX` before one. The compositor reports when it
//! showed each frame (`wp_presentation`), which gives the vblanks; where the
//! page's commits land is measured against them, and when they're out of
//! that range, the rate is set again at the moment that brings them back to
//! the aim: after the rate goes up for input (which happens at once, see
//! `pace` in `webview.rs`), and as they drift (the timer runs at a whole
//! number of frames a second, a little off the display's, and Chromium's
//! time per frame changes with the page). A set makes one frame early or
//! late, hence the range.
//!
//! Not while the compositor replaces many of the page's frames: those are
//! late for reasons of their own (the GPU can't keep up), and when they're
//! committed doesn't decide when they're ready.

use std::{
    collections::VecDeque,
    f64::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
};

/// Commits are aimed this long before a vblank (ns)...
const LEAD: u64 = 2_000_000;
/// ...and left alone while they land between these (ns): closer, and frames
/// running a little late miss their vblank; farther, and frames wait longer
/// than they need to.
const LEAD_MIN: u64 = 1_000_000;
const LEAD_MAX: u64 = 4_000_000;
/// On displays fast enough that `LEAD` is most of a refresh, commits are
/// aimed at least this far into it.
const EARLIEST: f64 = 0.25;
/// Frames shown needed to tell where commits land, and the most kept.
const SAMPLES: usize = 12;
const KEPT: usize = 32;
/// Left alone while the compositor replaced more than this share of frames.
const MAX_REPLACED: f64 = 0.1;
/// Frames under way when the rate is set keep the old timing: the commits
/// that count are those this many refreshes after it.
const SETTLE: u64 = 4;
/// After an aimed set, commits drift slowly; the next waits at least this
/// long (ns).
const MIN_INTERVAL: u64 = 500_000_000;
/// An aimed set is scheduled at least this far ahead (ns), for the thread
/// that makes it to wake in time.
const AHEAD: u64 = 500_000;

/// How long after a set (as a share of a refresh) a page's commits land,
/// as last measured on any page, as `f64` bits (NaN: not yet). It's about
/// the same for every page.
static OFFSET: AtomicU64 = AtomicU64::new(0x7ff8_0000_0000_0000);
/// Until then, about this long (ns): a first tick at most a refresh after
/// the set, and Chromium's frame reaching the compositor 2–3 ms later.
const OFFSET_GUESS: u64 = 3_500_000;

/// One of the page's frames, as the compositor reported it: when it was
/// committed, and when it was shown and the refresh period (`None`: the
/// compositor replaced it with a newer frame before showing it), in ns
/// (CLOCK_MONOTONIC).
#[derive(Clone, Copy, Debug)]
pub struct Presented {
    pub committed: u64,
    pub shown: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Timer {
    /// As CEF started it: when, unknown.
    Unknown,
    /// Set below the display's rate.
    Slow,
    /// Set to the display's rate at `at`, aimed or not.
    Full { at: u64, aimed: bool },
}

/// A frame since the timer was set: when it was committed, and if it was
/// shown, where in the refresh (as a share of it) its commit landed.
#[derive(Clone, Copy, Debug)]
struct Sample {
    committed: u64,
    landed: Option<f64>,
}

/// A page's frame timer, against the display's vblanks.
#[derive(Debug)]
pub struct Phase {
    /// A vblank and the refresh period (ns).
    grid: Option<(u64, u64)>,
    timer: Timer,
    samples: VecDeque<Sample>,
}

impl Default for Phase {
    fn default() -> Self {
        Self {
            grid: None,
            timer: Timer::Unknown,
            samples: VecDeque::new(),
        }
    }
}

impl Phase {
    /// The compositor showed or replaced one of the page's frames.
    pub fn presented(&mut self, frame: Presented) {
        if let Some((shown, refresh)) = frame.shown {
            if refresh == 0 || shown < frame.committed {
                return;
            }
            self.grid = Some((shown, refresh));
        }
        let Some((_, refresh)) = self.grid else {
            return;
        };
        match self.timer {
            Timer::Slow => return,
            Timer::Full { at, .. } if frame.committed < at + SETTLE * refresh => return,
            _ => {}
        }
        if self.samples.len() == KEPT {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample {
            committed: frame.committed,
            landed: frame
                .shown
                .map(|(shown, _)| phase(frame.committed, shown, refresh)),
        });
    }

    /// The rate is set at `at`, or as soon as CEF's thread gets to it: to
    /// the display's rate or below it.
    pub fn rate_set(&mut self, at: u64, full: bool) {
        self.timer = if full {
            Timer::Full { at, aimed: false }
        } else {
            Timer::Slow
        };
        self.samples.clear();
    }

    /// CEF's thread set the rate (the last one asked for) at `at`.
    pub fn timer_started(&mut self, at: u64) {
        let refresh = self.grid.map_or(0, |(_, refresh)| refresh);
        if let Timer::Full { at: planned, aimed } = &mut self.timer {
            // Set later than planned: off the aim, perhaps.
            if at.abs_diff(*planned) > refresh / 10 {
                *aimed = false;
            }
            *planned = at;
            self.samples
                .retain(|sample| sample.committed >= at + SETTLE * refresh);
        }
    }

    /// At the display's rate: when to set the rate again (CLOCK_MONOTONIC
    /// ns), if the page's commits land out of range.
    pub fn realign(&mut self, now: u64) -> Option<u64> {
        let (vblank, refresh) = self.grid?;
        match self.timer {
            Timer::Slow => return None,
            Timer::Full { at, aimed: true } if now < at + MIN_INTERVAL => return None,
            _ => {}
        }
        let shown: Vec<(u64, f64)> = self
            .samples
            .iter()
            .filter_map(|sample| Some((sample.committed, sample.landed?)))
            .collect();
        let replaced = self.samples.len() - shown.len();
        if shown.len() < SAMPLES || replaced as f64 > MAX_REPLACED * self.samples.len() as f64 {
            return None;
        }
        let landed = typical(shown.iter().map(|sample| sample.1))?;
        // How long after the set commits land.
        let offset = match self.timer {
            Timer::Full { at, .. } => typical(shown.iter().map(|&(committed, _)| {
                (committed.saturating_sub(at) % refresh) as f64 / refresh as f64
            })),
            _ => None,
        };
        if let Some(offset) = offset {
            OFFSET.store(offset.to_bits(), Ordering::Relaxed);
        }
        let lead = (1. - landed) * refresh as f64;
        if (LEAD_MIN as f64..=LEAD_MAX as f64).contains(&lead) {
            return None;
        }
        let offset = offset.unwrap_or_else(|| {
            let any = f64::from_bits(OFFSET.load(Ordering::Relaxed));
            if any.is_nan() {
                (OFFSET_GUESS % refresh) as f64 / refresh as f64
            } else {
                any
            }
        });
        let earliest = now + AHEAD;
        let wait = (aim(refresh) - offset - phase(earliest, vblank, refresh)).rem_euclid(1.);
        let at = earliest + (wait * refresh as f64) as u64;
        self.timer = Timer::Full { at, aimed: true };
        self.samples.clear();
        if crate::subsurface::present_log() {
            eprintln!(
                "brwsr: frame timer set again at {at}: commits landed {:.1} ms before a vblank",
                lead / 1e6
            );
        }
        Some(at)
    }
}

/// Where in the refresh commits are aimed, as a share of it.
fn aim(refresh: u64) -> f64 {
    (1. - LEAD as f64 / refresh as f64).max(EARLIEST)
}

/// `time`'s place in the refresh: the share of it since the last vblank.
fn phase(time: u64, vblank: u64, refresh: u64) -> f64 {
    (time as i128 - vblank as i128).rem_euclid(refresh as i128) as f64 / refresh as f64
}

/// A difference of places in the refresh, in [-0.5, 0.5).
fn wrap(difference: f64) -> f64 {
    (difference + 0.5).rem_euclid(1.) - 0.5
}

/// The typical place in the refresh: the median around the circular mean,
/// if they cluster at all (a page drawing unevenly has none to steer).
fn typical(places: impl Iterator<Item = f64> + Clone) -> Option<f64> {
    let (count, sin, cos) = places.clone().fold((0., 0., 0.), |(n, sin, cos), place| {
        (n + 1., sin + (TAU * place).sin(), cos + (TAU * place).cos())
    });
    if count == 0. || (sin * sin + cos * cos).sqrt() / count < 0.5 {
        return None;
    }
    let mean = sin.atan2(cos) / TAU;
    let mut deviations: Vec<f64> = places.map(|place| wrap(place - mean)).collect();
    deviations.sort_by(f64::total_cmp);
    Some((mean + deviations[deviations.len() / 2]).rem_euclid(1.))
}

/// Sets `host`'s frame rate at `at` (CLOCK_MONOTONIC ns; at once if it's
/// past), on CEF's UI thread, where the timer then starts; notes when in
/// `started` (see `Phase::timer_started`). `rate` is read then: of sets
/// made in a row, the last to run gives the newest rate.
pub fn set_rate(host: cef::BrowserHost, rate: Arc<AtomicI32>, started: Arc<AtomicU64>, at: u64) {
    use cef::ImplBrowserHost;
    let set = move || {
        crate::cef_app::post_to_ui_thread(move || {
            started.store(crate::subsurface::monotonic_ns(), Ordering::Relaxed);
            host.set_windowless_frame_rate(rate.load(Ordering::Relaxed));
        });
    };
    if at <= crate::subsurface::monotonic_ns() {
        set();
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("brwsr-vsync".into())
        .spawn(move || {
            let time = libc::timespec {
                tv_sec: (at / 1_000_000_000) as _,
                tv_nsec: (at % 1_000_000_000) as _,
            };
            // SAFETY: a valid timespec; no remainder is asked for.
            while unsafe {
                libc::clock_nanosleep(
                    libc::CLOCK_MONOTONIC,
                    libc::TIMER_ABSTIME,
                    &time,
                    std::ptr::null_mut(),
                )
            } == libc::EINTR
            {}
            set();
        });
    if let Err(error) = spawned {
        eprintln!("brwsr: can't start a thread: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFRESH: u64 = 6_060_606;
    const VBLANK: u64 = 1_000_000_000;
    /// From a set to its frames' commits.
    const PIPELINE: u64 = 3_600_000;

    /// `count` frames from a timer set at `at`, committed `PIPELINE` after
    /// each tick and shown at the second vblank after that.
    fn frames(phase: &mut Phase, at: u64, from_tick: u64, count: u64) {
        for tick in from_tick..from_tick + count {
            let committed = at + tick * REFRESH + PIPELINE;
            let shown = VBLANK + ((committed - VBLANK) / REFRESH + 2) * REFRESH;
            phase.presented(Presented {
                committed,
                shown: Some((shown, REFRESH)),
            });
        }
    }

    fn landing(at: u64) -> f64 {
        super::phase(at + PIPELINE, VBLANK, REFRESH)
    }

    #[test]
    fn realigns_commits_out_of_range() {
        let mut phase = Phase::default();
        // Commits 5.5 ms before a vblank.
        let at = VBLANK + REFRESH / 2;
        phase.rate_set(at, true);
        frames(&mut phase, at, 0, 20);
        let now = at + 20 * REFRESH + PIPELINE;
        let next = phase.realign(now).expect("realigned");
        assert!(next >= now + AHEAD && next < now + AHEAD + REFRESH);
        assert!(wrap(landing(next) - aim(REFRESH)).abs() < 0.01);
        // Aimed: commits land on the aim, and it holds.
        frames(&mut phase, next, 0, 40);
        assert_eq!(phase.realign(next + 40 * REFRESH + MIN_INTERVAL), None);
    }

    #[test]
    fn measures_from_when_cef_set_the_rate() {
        let mut phase = Phase::default();
        let planned = VBLANK;
        phase.rate_set(planned, true);
        // CEF's thread was busy: the timer started 2.5 ms late.
        let started = planned + 2_500_000;
        frames(&mut phase, started, 0, 20);
        phase.timer_started(started);
        let now = started + 20 * REFRESH + PIPELINE;
        let next = phase.realign(now).expect("realigned");
        assert!(wrap(landing(next) - aim(REFRESH)).abs() < 0.01);
    }

    #[test]
    fn an_aimed_timer_waits_before_realigning() {
        let mut phase = Phase::default();
        let at = VBLANK + REFRESH / 2;
        phase.rate_set(at, true);
        frames(&mut phase, at, 0, 20);
        let next = phase.realign(at + 20 * REFRESH + PIPELINE).unwrap();
        // Commits move out of range at once (a different pipeline).
        let drifted = next + REFRESH / 3;
        frames(&mut phase, drifted, 0, 40);
        assert_eq!(phase.realign(next + 40 * REFRESH), None);
        assert!(phase.realign(next + MIN_INTERVAL).is_some());
    }

    #[test]
    fn not_while_slow_or_uneven() {
        let mut phase = Phase::default();
        phase.rate_set(VBLANK, false);
        frames(&mut phase, VBLANK, 0, 20);
        assert_eq!(phase.realign(VBLANK + 30 * REFRESH), None);

        let mut phase = Phase::default();
        phase.rate_set(VBLANK, true);
        for i in 0..20u64 {
            let committed = VBLANK + (i + 5) * REFRESH + i * REFRESH / 7;
            phase.presented(Presented {
                committed,
                shown: Some((
                    VBLANK + ((committed - VBLANK) / REFRESH + 2) * REFRESH,
                    REFRESH,
                )),
            });
        }
        assert_eq!(phase.realign(VBLANK + 30 * REFRESH), None);
    }

    #[test]
    fn not_while_frames_are_replaced() {
        let mut phase = Phase::default();
        let at = VBLANK + REFRESH / 2;
        phase.rate_set(at, true);
        frames(&mut phase, at, 0, 20);
        for tick in 20..24 {
            phase.presented(Presented {
                committed: at + tick * REFRESH + PIPELINE,
                shown: None,
            });
        }
        assert_eq!(phase.realign(at + 30 * REFRESH), None);
    }

    #[test]
    fn a_timer_started_by_cef_is_aimed_too() {
        let mut phase = Phase::default();
        // CEF started the timer at some time unknown.
        frames(&mut phase, VBLANK + REFRESH / 2, 0, 20);
        let now = VBLANK + 30 * REFRESH;
        let next = phase.realign(now).expect("realigned");
        assert!(next >= now + AHEAD && next < now + AHEAD + REFRESH);
    }

    #[test]
    fn places() {
        assert_eq!(super::phase(VBLANK + REFRESH / 2, VBLANK, REFRESH), 0.5);
        assert!(super::phase(VBLANK - REFRESH / 4, VBLANK, REFRESH) > 0.74);
        assert!((wrap(0.95 - 0.05) + 0.1).abs() < 1e-9);
        let near_wrap = [0.98, 0.99, 0.0, 0.01, 0.02];
        let typical = typical(near_wrap.iter().copied()).unwrap();
        assert!(wrap(typical).abs() < 1e-9);
        assert!((aim(REFRESH) - 0.67).abs() < 0.01);
        assert_eq!(aim(1_000_000), EARLIEST);
    }
}
