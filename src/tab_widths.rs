//! How wide the tabs are, and how they move between widths.
//!
//! Widths depend only on how many tabs there are and the room for them, never
//! on titles, so a page loading or retitling doesn't move anything:
//!
//! - Inactive tabs all get the same width, as wide as the room allows up to
//!   [`MAX`], and down to [`MIN`]. More tabs than fit at that scroll (see
//!   [`Scroll`]): no scrollbar, the wheel or a touchpad moves them.
//! - The active tab (the smart search field) gets the rest of the room, and
//!   never less than [`ACTIVE_MIN`].
//! - After a tab is closed with the pointer, the widths stay as they were
//!   until the pointer leaves the tabs (as in Chrome), so the next tab's close
//!   button lands under the pointer: see `Browser::freeze_tab_widths`.
//!
//! Changes in width animate with the desktop's window timings (see
//! `motion.rs`): a new tab grows from nothing as a window opens, a closed one
//! shrinks away as a window closes (see [`Closing`]), and tabs trade widths
//! (switching tabs, others opening or closing) as windows move. Resizing the
//! window snaps, as do all changes when the desktop asks for reduced motion.
//! Every width is a whole number of pixels, so edges stay sharp.

use crate::motion::{self, Motion};
use std::{collections::HashMap, time::Instant};

/// The active tab's narrowest.
pub const ACTIVE_MIN: f32 = 300.;
/// An inactive tab's narrowest and widest. At its narrowest a tab still
/// shows its favicon and the start of its title (four or five letters at
/// Omarchy's default text size), so tabs of one site can be told apart;
/// once tabs would be narrower, they scroll instead. Before they scrolled,
/// tabs went down to 50, favicon only.
pub const MIN: f32 = 120.;
pub const MAX: f32 = 300.;
/// Below this, a title shows too little to recognize: favicons only, as a
/// tab grows in or shrinks away.
pub const TITLED_MIN: f32 = 90.;

/// The widths tabs head for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub active: f32,
    pub inactive: f32,
}

/// The widths for `tabs` tabs in `room` pixels, with `gap` between tabs.
pub fn target(room: f32, tabs: usize, gap: f32) -> Target {
    let inactive_tabs = tabs.saturating_sub(1) as f32;
    let room = room - inactive_tabs * gap;
    let inactive = if inactive_tabs > 0. {
        ((room - ACTIVE_MIN) / inactive_tabs).clamp(MIN, MAX).floor()
    } else {
        MAX
    };
    Target {
        active: (room - inactive_tabs * inactive).floor().max(ACTIVE_MIN),
        inactive,
    }
}

impl Target {
    /// For tabs that take only the room they need (the floating toolbar's):
    /// while inactive tabs are at their widest, the active tab is at its
    /// narrowest rather than taking the rest. Once they're narrower, the
    /// tabs fill the room as before.
    pub fn collapsed(self) -> Self {
        if self.inactive >= MAX {
            Target {
                active: self.active.min(ACTIVE_MIN),
                ..self
            }
        } else {
            self
        }
    }
}

/// A width on its way from `from` to `to`.
#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    motion: Motion,
}

impl Tween {
    fn new(from: f32, to: f32, now: Instant, motion: Motion) -> Self {
        Self {
            from,
            to,
            start: now,
            motion,
        }
    }

    fn still(width: f32, now: Instant) -> Self {
        Self::new(width, width, now, motion::RESIZE)
    }

    fn value(&self, now: Instant) -> f32 {
        let eased = self.motion.at(now.saturating_duration_since(self.start));
        (self.from + (self.to - self.from) * eased).round()
    }

    fn done(&self, now: Instant) -> bool {
        self.from == self.to || self.motion.done(now.saturating_duration_since(self.start))
    }
}

/// A closed tab's space, shrinking away before the tab now in its place
/// (`before`, a tab's id; `None` at the end).
pub struct Closing {
    pub before: Option<u64>,
    tween: Tween,
}

/// The tabs' widths over time, by tab id.
#[derive(Default)]
pub struct Animator {
    tweens: HashMap<u64, Tween>,
    closing: Vec<Closing>,
    room: f32,
    /// Whether the tabs have been laid out before: the first tabs appear
    /// at their widths, not growing.
    shown: bool,
    /// Whether this frame's widths snap to their targets.
    snap: bool,
}

impl Animator {
    /// Starts a frame with `room` for the tabs. A changed room (a resized
    /// window) snaps, as does `reduce_motion`.
    pub fn begin(&mut self, room: f32, reduce_motion: bool) {
        self.snap = !self.shown || reduce_motion || (room - self.room).abs() >= 0.5;
        self.room = room;
        if self.snap {
            self.closing.clear();
        }
    }

    /// Whether this frame's widths snap rather than ease.
    pub fn snaps(&self) -> bool {
        self.snap
    }

    /// The width to draw tab `id` at, heading for `to`.
    pub fn width(&mut self, id: u64, to: f32, now: Instant) -> f32 {
        let snap = self.snap;
        // A new tab grows from nothing.
        let tween = self
            .tweens
            .entry(id)
            .or_insert_with(|| Tween::new(if snap { to } else { 0. }, to, now, motion::OPEN));
        if snap {
            *tween = Tween::still(to, now);
        } else if (tween.to - to).abs() >= 0.5 {
            *tween = Tween::new(tween.value(now), to, now, motion::RESIZE);
        }
        tween.value(now)
    }

    /// Tab `id` closed while `width` wide (with the gap after it), and the
    /// tab with id `before` (if any) took its place.
    pub fn closed(&mut self, id: u64, width: f32, before: Option<u64>, now: Instant) {
        self.tweens.remove(&id);
        if self.shown {
            self.closing.push(Closing {
                before,
                tween: Tween::new(width, 0., now, motion::CLOSE),
            });
        }
    }

    /// Room after the tabs, `space` wide, that shrinks away as a window
    /// resizes: what the floating toolbar kept for closed tabs while the
    /// widths were frozen.
    pub fn shrink_away(&mut self, space: f32, now: Instant) {
        if !self.snap && space >= 0.5 {
            self.closing.push(Closing {
                before: None,
                tween: Tween::new(space.round(), 0., now, motion::RESIZE),
            });
        }
    }

    /// The space closed tabs leave before tab `before`, shrinking.
    pub fn closing_before(&self, before: Option<u64>, now: Instant) -> f32 {
        self.closing
            .iter()
            .filter(|closing| closing.before == before)
            .map(|closing| closing.tween.value(now))
            .sum()
    }

    /// Ends the frame: forgets tabs that are gone and spaces that have
    /// shrunk away. Returns whether anything is still moving.
    pub fn end(&mut self, ids: &[u64], now: Instant) -> bool {
        self.shown = true;
        self.tweens.retain(|id, _| ids.contains(id));
        self.closing.retain(|closing| {
            !closing.tween.done(now) && closing.before.is_none_or(|before| ids.contains(&before))
        });
        !self.closing.is_empty() || self.tweens.values().any(|tween| !tween.done(now))
    }

    /// The width tab `id` was last drawn at.
    pub fn current(&self, id: u64, now: Instant) -> Option<f32> {
        self.tweens.get(&id).map(|tween| tween.value(now))
    }
}

/// How far the tabs are scrolled, when more than fit. A wheel notch, or the
/// active tab coming into view, eases there as tabs trade widths; a
/// touchpad moves them directly, as its fingers do.
pub struct Scroll {
    tween: Tween,
}

impl Default for Scroll {
    fn default() -> Self {
        Self {
            tween: Tween::still(0., Instant::now()),
        }
    }
}

impl Scroll {
    /// How far to draw the tabs scrolled, in whole pixels, with `overflow`
    /// pixels of them not fitting now.
    pub fn offset(&self, overflow: f32, now: Instant) -> f32 {
        self.tween.value(now).min(overflow.floor()).max(0.)
    }

    /// Scrolls by `delta`, easing there if `ease`, no further than `limit`:
    /// how far the tabs scroll once they stop moving.
    pub fn by(&mut self, delta: f32, ease: bool, limit: f32, now: Instant) {
        self.go((self.tween.to + delta).clamp(0., limit.max(0.)), ease, now);
    }

    /// Scrolls just far enough that `start..end` shows in a view `view`
    /// wide, no further than `limit`.
    pub fn reveal(&mut self, start: f32, end: f32, view: f32, limit: f32, ease: bool, now: Instant) {
        let to = self.tween.to;
        let to = if start < to {
            start
        } else if end > to + view {
            end - view
        } else {
            to
        };
        self.go(to.clamp(0., limit.max(0.)), ease, now);
    }

    /// Keeps it within `limit`, as tabs close or the window widens.
    pub fn limit(&mut self, limit: f32, ease: bool, now: Instant) {
        if self.tween.to > limit.max(0.) {
            self.go(limit.max(0.), ease, now);
        }
    }

    fn go(&mut self, to: f32, ease: bool, now: Instant) {
        if to == self.tween.to {
            return;
        }
        self.tween = if ease {
            Tween::new(self.tween.value(now), to, now, motion::RESIZE)
        } else {
            Tween::still(to, now)
        };
    }

    /// Whether it's still easing.
    pub fn moving(&self, now: Instant) -> bool {
        !self.tween.done(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_the_room_equally() {
        // Few tabs: inactive ones at their widest, the active one the rest.
        assert_eq!(
            target(2000., 3, 8.),
            Target {
                active: 2000. - 16. - 600.,
                inactive: 300.
            }
        );
        // Many: they shrink alike, leaving the active tab its narrowest.
        let many = target(2000., 11, 8.);
        assert_eq!(many.inactive, ((2000f32 - 80. - 300.) / 10.).floor());
        assert!(many.active >= ACTIVE_MIN);
        // Too many: inactive tabs stop at their narrowest, and scroll.
        assert_eq!(target(2000., 100, 8.).inactive, MIN);
        // Alone: the active tab takes it all.
        assert_eq!(target(2000., 1, 8.).active, 2000.);
    }

    #[test]
    fn collapsed_tabs_take_what_they_need() {
        // Room to spare: every tab at its widest, the active one too.
        assert_eq!(
            target(2000., 3, 8.).collapsed(),
            Target {
                active: ACTIVE_MIN,
                inactive: MAX
            }
        );
        assert_eq!(target(2000., 1, 8.).collapsed().active, ACTIVE_MIN);
        // Squeezed: they fill the room as before.
        let many = target(2000., 11, 8.);
        assert_eq!(many.collapsed(), many);
    }

    #[test]
    fn eases_new_tabs_in_but_not_the_first() {
        let start = Instant::now();
        let mut animator = Animator::default();
        animator.begin(1000., false);
        assert_eq!(animator.width(1, 300., start), 300.);
        assert!(!animator.end(&[1], start));

        animator.begin(1000., false);
        assert_eq!(animator.width(2, 300., start), 0.);
        let later = start + motion::OPEN.duration / 2;
        let halfway = animator.width(2, 300., later);
        assert!(halfway > 150. && halfway < 300., "{halfway}");
        assert!(animator.end(&[1, 2], later));
        assert_eq!(animator.width(2, 300., start + motion::OPEN.duration), 300.);
    }

    #[test]
    fn snaps_when_the_window_resizes() {
        let start = Instant::now();
        let mut animator = Animator::default();
        animator.begin(1000., false);
        animator.width(1, 300., start);
        animator.end(&[1], start);
        animator.begin(1200., false);
        assert_eq!(animator.width(1, 400., start), 400.);
    }

    #[test]
    fn shrinks_closed_tabs_away() {
        let start = Instant::now();
        let mut animator = Animator::default();
        animator.begin(1000., false);
        animator.width(1, 300., start);
        animator.width(2, 300., start);
        animator.end(&[1, 2], start);
        animator.closed(1, 308., Some(2), start);
        assert_eq!(animator.closing_before(Some(2), start), 308.);
        // Linear, as a window closing.
        let halfway = start + motion::CLOSE.duration / 2;
        assert_eq!(animator.closing_before(Some(2), halfway), 154.);
        let done = start + motion::CLOSE.duration;
        assert_eq!(animator.closing_before(Some(2), done), 0.);
        assert!(!animator.end(&[2], done));
    }

    #[test]
    fn scrolls_within_the_tabs() {
        let start = Instant::now();
        let done = start + motion::RESIZE.duration;
        let mut scroll = Scroll::default();
        // A wheel notch eases; a touchpad moves at once.
        scroll.by(128., true, 1000., start);
        assert_eq!(scroll.offset(1000., start), 0.);
        assert!(scroll.moving(start));
        assert_eq!(scroll.offset(1000., done), 128.);
        scroll.by(-28., false, 1000., done);
        assert_eq!(scroll.offset(1000., done), 100.);
        // Not past either end.
        scroll.by(-500., false, 1000., done);
        assert_eq!(scroll.offset(1000., done), 0.);
        scroll.by(5000., false, 1000., done);
        assert_eq!(scroll.offset(1000., done), 1000.);
        // Nor past what overflows now, while tabs shrink away.
        assert_eq!(scroll.offset(600., done), 600.);
        scroll.limit(600., false, done);
        scroll.by(-100., false, 1000., done);
        assert_eq!(scroll.offset(1000., done), 500.);
    }

    #[test]
    fn reveals_just_enough() {
        let now = Instant::now();
        let mut scroll = Scroll::default();
        scroll.by(400., false, 2000., now);
        // In view: stays.
        scroll.reveal(500., 800., 1000., 2000., false, now);
        assert_eq!(scroll.offset(2000., now), 400.);
        // Past the end: its end comes to the view's end.
        scroll.reveal(1300., 1600., 1000., 2000., false, now);
        assert_eq!(scroll.offset(2000., now), 600.);
        // Before the start: its start comes to the view's start.
        scroll.reveal(100., 400., 1000., 2000., false, now);
        assert_eq!(scroll.offset(2000., now), 100.);
    }
}
