//! How often Chromium draws a page: its windowless frame rate, adapted to
//! what changes on the page.
//!
//! Off screen, Chromium draws and copies the whole page for every frame,
//! however little of it changed. On a 165 Hz display, the pulsing dot in
//! Wikipedia's toolbar kept the GPU 20% busy that way (3 W), where Chrome,
//! drawing only what changed, kept it 1% busy. So while only small parts of
//! the page change and nothing is pointed at, typed or scrolled, frames come
//! at `LOW_RATE`. Any larger change, any input, or sound playing brings back
//! the display's rate at once.
//!
//! A small video playing muted (under `SMALL` of the page) plays at
//! `LOW_RATE` too; one with sound doesn't.

use std::time::{Duration, Instant};

/// Frames per second while only small parts of the page change.
pub const LOW_RATE: i32 = 30;
/// The largest share of the page a frame may change and still count as a
/// small change (a 4K page: about 400 × 400 pixels).
const SMALL: f64 = 0.02;
/// How long the display's rate stays after input or a larger change.
const HOLD: Duration = Duration::from_millis(500);

pub struct Pacer {
    /// The display's rate.
    full_rate: i32,
    /// Input or a larger change, last.
    active: Instant,
}

impl Default for Pacer {
    fn default() -> Self {
        Self::new(60, Instant::now())
    }
}

impl Pacer {
    pub fn new(full_rate: i32, now: Instant) -> Self {
        Self { full_rate, active: now }
    }

    /// The display's rate.
    pub fn full_rate(&self) -> i32 {
        self.full_rate
    }

    /// A frame arrived, having changed `share` of the page (1 when unknown).
    pub fn frame(&mut self, share: f64, now: Instant) {
        if share > SMALL {
            self.active = now;
        }
    }

    /// The page got input: pointer, wheel or keys.
    pub fn input(&mut self, now: Instant) {
        self.active = now;
    }

    /// The rate the page should be drawn at now.
    pub fn rate(&self, audible: bool, now: Instant) -> i32 {
        if audible || now.saturating_duration_since(self.active) < HOLD {
            self.full_rate
        } else {
            LOW_RATE.min(self.full_rate)
        }
    }
}

/// The share of a `content` sized page an update rect covers.
pub fn share(update: (i32, i32), content: (u32, u32)) -> f64 {
    let area = content.0 as f64 * content.1 as f64;
    if area <= 0. {
        return 1.;
    }
    (update.0.max(0) as f64 * update.1.max(0) as f64 / area).min(1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn small_changes_slow_down_after_the_hold() {
        let t = Instant::now();
        let mut pacer = Pacer::new(165, t);
        pacer.frame(0.001, t + 100 * MS);
        assert_eq!(pacer.rate(false, t + 400 * MS), 165);
        pacer.frame(0.001, t + 600 * MS);
        assert_eq!(pacer.rate(false, t + 600 * MS), LOW_RATE);
    }

    #[test]
    fn a_larger_change_or_input_speeds_up_at_once() {
        let t = Instant::now();
        let mut pacer = Pacer::new(165, t);
        assert_eq!(pacer.rate(false, t + 1000 * MS), LOW_RATE);
        pacer.frame(0.5, t + 1000 * MS);
        assert_eq!(pacer.rate(false, t + 1000 * MS), 165);
        assert_eq!(pacer.rate(false, t + 1600 * MS), LOW_RATE);
        pacer.input(t + 1600 * MS);
        assert_eq!(pacer.rate(false, t + 1600 * MS), 165);
    }

    #[test]
    fn sound_keeps_the_full_rate() {
        let t = Instant::now();
        let pacer = Pacer::new(165, t);
        assert_eq!(pacer.rate(true, t + 10_000 * MS), 165);
    }

    #[test]
    fn never_faster_than_the_display() {
        let t = Instant::now();
        let pacer = Pacer::new(24, t);
        assert_eq!(pacer.rate(false, t + 1000 * MS), 24);
    }

    #[test]
    fn shares() {
        assert_eq!(share((3840, 2160), (3840, 2160)), 1.);
        assert!(share((40, 40), (3840, 2160)) < SMALL);
        assert!(share((800, 600), (3840, 2160)) > SMALL);
        assert_eq!(share((10, 10), (0, 0)), 1.);
    }
}
