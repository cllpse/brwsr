//! The toolbar displayed on top of the page (`Toggle::OnTop` in
//! `settings.rs`): floating over it, at the top or the bottom, it covers a
//! band of the page, and keeps out of its way.
//!
//! - At the bottom, where chat apps keep their message fields, sites their
//!   cookie banners and video players their controls, it rises above what
//!   stays there: a script in each page's main frame ([`dodge_script`])
//!   finds what the page keeps under the toolbar and reports how far up it
//!   reaches, through the console as `audio.rs`'s does. At the top, pages
//!   make room for it instead (`top.rs`). Small instead of rising
//!   (`Toggle::Shrink`), it stays put and turns small, as small until used,
//!   while there's something there.
//! - Hidden while reading (`settings::Show::Hide`): [`Hiding`] follows the
//!   reader's input in the page, as mobile browsers do. Moving down the page
//!   or typing in it hides the toolbar; moving back up, or pointing at the
//!   window's edge under it, shows it. brwsr forwards every wheel event and
//!   key, so it sees the direction even where a page scrolls a panel of its
//!   own.
//! - Small until used (`settings::Show::Small`): the toolbar shows just the
//!   site until pointed at or its field is focused (`Browser::render`), and
//!   [`Morph`]s between the two.
//!
//! The toolbar moves as the desktop's windows do ([`Tween`], `motion.rs`):
//! it rises out of the way as a window moves, and comes back into sight and
//! leaves it as a window opens and closes.

use crate::motion::{self, Motion};
use crate::settings::Position;
use std::time::Instant;

/// What the reader did in the page, for a toolbar hidden while reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reading {
    /// Moved down the page by so many pixels: scrolled, or pressed a key
    /// that scrolls (counted as [`KEY_TRAVEL`]).
    Down(f32),
    /// Moved back up.
    Up(f32),
    /// Typed into the page.
    Typed,
    /// Pointed at the window's top or bottom edge: only the one the toolbar
    /// is at brings it back.
    Edge(Position),
}

/// How far the page has to move one way before the toolbar follows: less
/// than one notch of a mouse wheel (40 px, see `WebView`'s `on_scroll`), so
/// a notch is enough, more than a touchpad's stray drift.
pub const TRAVEL: f32 = 24.;

/// What a key that scrolls counts for: enough on its own.
pub const KEY_TRAVEL: f32 = TRAVEL;

/// How near the window's edge the pointer brings a hidden toolbar back:
/// beyond where the toolbar shows, so what it then covers isn't what the
/// pointer is on.
pub const EDGE: f32 = 24.;

/// What a key pressed in the page means for a toolbar hidden while reading:
/// `key` as GPUI names it, `shift` held, and `command` for Ctrl, Alt or
/// Super, whose shortcuts mean neither.
pub fn reading_for_key(key: &str, shift: bool, command: bool) -> Option<Reading> {
    if command {
        return None;
    }
    Some(match key {
        "shift" | "control" | "alt" | "platform" | "function" | "capslock" => return None,
        "up" | "pageup" | "home" => Reading::Up(KEY_TRAVEL),
        "space" if shift => Reading::Up(KEY_TRAVEL),
        "down" | "pagedown" | "end" | "space" => Reading::Down(KEY_TRAVEL),
        _ => Reading::Typed,
    })
}

/// Whether a toolbar hidden while reading is hidden, from the reader's
/// input in the page.
#[derive(Default)]
pub struct Hiding {
    hidden: bool,
    /// How far the page moved down (positive) or up since it last turned.
    travel: f32,
}

impl Hiding {
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// Notes `reading`. Returns whether the toolbar hides or shows.
    pub fn read(&mut self, reading: Reading) -> bool {
        let hidden = match reading {
            Reading::Down(by) => {
                self.travel = self.travel.max(0.) + by;
                self.hidden || self.travel >= TRAVEL
            }
            Reading::Up(by) => {
                self.travel = self.travel.min(0.) - by;
                self.hidden && -self.travel < TRAVEL
            }
            Reading::Typed => true,
            Reading::Edge(_) => false,
        };
        self.set(hidden)
    }

    /// Shows the toolbar: another tab or page is in front, or the smart
    /// search field was focused. Returns whether it was hidden.
    pub fn show(&mut self) -> bool {
        self.set(false)
    }

    fn set(&mut self, hidden: bool) -> bool {
        if hidden != self.hidden {
            self.travel = 0.;
        }
        std::mem::replace(&mut self.hidden, hidden) != hidden
    }
}

/// A value heading for where it's told, along a [`Motion`]: a place, a
/// width, an opacity. Told somewhere else on the way, it sets off from
/// where it is.
pub struct Tween {
    from: f32,
    to: f32,
    motion: Motion,
    started: Option<Instant>,
}

impl Tween {
    pub fn new(at: f32) -> Self {
        Self { from: at, to: at, motion: motion::RESIZE, started: None }
    }

    /// Heads for `to` along `motion`, unless already headed there. Returns
    /// where it is.
    pub fn at(&mut self, to: f32, motion: Motion, now: Instant, reduce_motion: bool) -> f32 {
        if to != self.to {
            self.from = self.value(now);
            self.to = to;
            self.motion = motion;
            self.started = (!reduce_motion).then_some(now);
        }
        self.value(now)
    }

    /// Still on its way: draw again next frame.
    pub fn moving(&self, now: Instant) -> bool {
        self.started.is_some_and(|started| !self.motion.done(now - started))
    }

    /// Where it's headed.
    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn value(&self, now: Instant) -> f32 {
        match self.started {
            Some(started) if !self.motion.done(now - started) => {
                self.from + (self.to - self.from) * self.motion.at(now - started)
            }
            _ => self.to,
        }
    }
}

/// How far the floating toolbar is along from small to full (`width`, 0 to
/// 1), and the opacity of what each shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub width: f32,
    pub small: f32,
    pub full: f32,
}

/// The floating toolbar turning small or full (small until used). Its width
/// changes as a window resizes ([`motion::RESIZE`]), and what it shows
/// crossfades as hover controls do ([`motion::FADE`]), one after the other,
/// so the full toolbar only shows at its full width: its pills follow its
/// rounded ends there, and would stick out past them while it's narrower.
/// Growing, the site fades out as the toolbar widens, then the full
/// toolbar fades in. Shrinking, it fades out, then the toolbar narrows as
/// the site fades in.
pub struct Morph {
    width: Tween,
    small: Tween,
    full: Tween,
}

impl Morph {
    pub fn new(full: bool) -> Self {
        let full = if full { 1. } else { 0. };
        Self { width: Tween::new(full), small: Tween::new(1. - full), full: Tween::new(full) }
    }

    /// Heads for full or small. Returns where it is.
    pub fn at(&mut self, full: bool, now: Instant, reduce_motion: bool) -> Shape {
        if full {
            self.width.at(1., motion::RESIZE, now, reduce_motion);
            self.small.at(0., motion::FADE, now, reduce_motion);
            let wide = self.width.value(now) >= 1.;
            self.full.at(if wide { 1. } else { 0. }, motion::FADE, now, reduce_motion);
        } else {
            self.full.at(0., motion::FADE, now, reduce_motion);
            if self.full.value(now) <= 0. {
                self.width.at(0., motion::RESIZE, now, reduce_motion);
                self.small.at(1., motion::FADE, now, reduce_motion);
            }
        }
        Shape {
            width: self.width.value(now),
            small: self.small.value(now),
            full: self.full.value(now),
        }
    }

    /// On its way: draw again next frame.
    pub fn moving(&self, now: Instant) -> bool {
        self.width.moving(now) || self.small.moving(now) || self.full.moving(now)
    }
}

/// Starts the dodge script's messages on the console.
const MARKER: &str = "\u{1}brwsr-dodge:";

/// How tall a box the toolbar rises above, at most, as a share of the
/// page's height: a full-height layout, a modal's backdrop or a map isn't
/// one to rise above.
const MOST: f32 = 0.4;

/// How often, at most, the script looks, in milliseconds (see
/// `PAGE_SCRIPT`).
pub const THROTTLE_MS: u32 = 150;

/// Finds what the page keeps at its bottom under the toolbar: in the
/// toolbar's band (`side` of the width in from each side; `bottom` above
/// the page's bottom edge and `height` tall, in device pixels), the boxes
/// that stay put as the page scrolls. Those are fixed, stuck to the bottom
/// (`position: sticky` with a `bottom`), or, in a page that doesn't scroll,
/// outside anything that does: a chat app's message field. Each box is the
/// largest around what's at that point, up to `most` of the page's height.
/// A focused field under the toolbar counts too. It reports how far up from
/// the page's bottom they reach, in device pixels, when that changes.
///
/// It looks at ten points in the band, in two rows. It looks again as the
/// page changes, scrolls, resizes or moves focus, at most every `throttle`
/// ms, and only while the page is idle: after it has drawn, so the page's
/// layout is already done and the look doesn't force it, and a point at a
/// time, so it never holds up the page's own work (`schedule`). It
/// doesn't watch inline styles: pages that animate in script rewrite them
/// every frame, which would have it look all through a playing video (a
/// banner is put in, or its class changes, as it comes up). Run again, it
/// takes a new band; `stop()` on `window[Symbol.for(marker)]` ends it.
const PAGE_SCRIPT: &str = r#"(marker, side, bottom, height, most, throttle) => {
  const key = Symbol.for(marker);
  if (window[key]) { window[key].place(side, bottom, height); return; }
  const send = console.debug.bind(console);
  let on = true, timer = 0, reported = 0;

  const scrolls = (e) => {
    const overflow = getComputedStyle(e).overflowY;
    return (overflow === 'auto' || overflow === 'scroll') && e.scrollHeight > e.clientHeight + 1;
  };
  const stays = (e) => {
    let inScroller = false;
    for (let a = e; a && a.nodeType === 1; a = a.parentElement) {
      const style = getComputedStyle(a);
      if (style.position === 'fixed') return true;
      if (style.position === 'sticky' && style.bottom !== 'auto') return true;
      if (a !== e && scrolls(a)) inScroller = true;
    }
    if (inScroller) return false;
    const root = document.scrollingElement;
    return !root || root.scrollHeight <= root.clientHeight + 1;
  };
  const editable = (e) => e && (e.isContentEditable
    || e.tagName === 'TEXTAREA'
    || (e.tagName === 'INPUT' && !/^(button|checkbox|radio|range|submit|reset|file|color|image|hidden)$/.test(e.type)));

  // A look over the toolbar's band, a point at a time (see `schedule`).
  function* look() {
    const dpr = devicePixelRatio, w = innerWidth, h = innerHeight;
    const top = h - (bottom + height) / dpr, low = h - bottom / dpr;
    const left = w * side, right = w * (1 - side);
    let reach = 0;
    const seen = new Set();
    for (const fy of [0.25, 0.75]) {
      for (const fx of [0.02, 0.25, 0.5, 0.75, 0.98]) {
        const hit = document.elementFromPoint(left + (right - left) * fx, top + (low - top) * fy);
        if (hit && !seen.has(hit)) {
          seen.add(hit);
          let box = null;
          // A short document's background can be hit below its root box.
          // Neither the root nor the body is an obstruction to dodge.
          for (let a = hit; a && a !== document.body && a !== document.documentElement; a = a.parentElement) {
            const rect = a.getBoundingClientRect();
            if (rect.height > h * most) break;
            box = rect;
          }
          if (box && stays(hit)) reach = Math.max(reach, h - box.top);
        }
        yield;
      }
    }
    const focused = document.activeElement;
    if (editable(focused)) {
      const rect = focused.getBoundingClientRect();
      if (rect.bottom > top && rect.top < low && rect.right > left && rect.left < right && rect.height <= h * most) {
        reach = Math.max(reach, h - rect.top);
      }
    }
    const lift = Math.round(reach * dpr);
    if (Math.abs(lift - reported) >= 2) {
      reported = lift;
      send(marker + lift);
    }
  }
  // Looks once the page is idle after drawing, so its layout is done, and
  // only while it stays idle: a hit test costs up to 0.3 ms on a YouTube
  // video's page, so a look is spread over idle periods, a point at a time,
  // and never holds up a frame. At most every `throttle` ms, and less often
  // where looking costs more, so it takes at most a twentieth of the page's
  // time. The first change after a quiet spell is looked at right away:
  // waiting `throttle` ms for it, the toolbar stayed over a banner that had
  // come up for 160 ms before it moved, which read as lag. While something
  // that stays put slides or fades in or out (a CSS animation or transition
  // with an end), it's looked at again as soon as the cost allows, so the
  // toolbar moves with it: looking only at its start and end, the toolbar
  // stayed put while a banner rose under it and moved once it was up.
  let pass = null, again = false, cost = 0, last = 0, looked = -Infinity;
  const moving = new Set();
  const step = (deadline) => {
    if (!on || document.hidden) { pass = null; return; }
    const began = performance.now();
    let done;
    do { done = pass.next().done; } while (!done && deadline.timeRemaining() > 1);
    cost += performance.now() - began;
    if (!done) { requestIdleCallback(step, { timeout: throttle }); return; }
    pass = null;
    last = cost;
    if (again || moving.size) { again = false; schedule(); }
  };
  const schedule = () => {
    if (!on) return;
    if (pass) { again = true; return; }
    if (timer) return;
    const spacing = moving.size ? last * 20 : Math.max(throttle, last * 20);
    const wait = looked + spacing - performance.now();
    timer = setTimeout(() => {
      timer = 0;
      if (!on || document.hidden) return;
      pass = look();
      cost = 0;
      looked = performance.now();
      requestIdleCallback(step, { timeout: throttle });
    }, Math.max(0, wait));
  };

  new MutationObserver(schedule).observe(document, {
    childList: true, subtree: true, attributes: true,
    attributeFilter: ['class', 'hidden', 'open'],
  });
  for (const type of ['scroll', 'resize', 'focusin', 'focusout', 'transitionend', 'animationend', 'visibilitychange', 'load']) {
    addEventListener(type, schedule, { capture: true, passive: true });
  }
  const ends = (e) => e.target.getAnimations?.().some(a => Number.isFinite(a.effect?.getComputedTiming().endTime));
  for (const type of ['animationstart', 'transitionrun']) {
    addEventListener(type, (e) => {
      if (e.target.nodeType === 1 && ends(e) && stays(e.target)) { moving.add(e.target); schedule(); }
    }, { capture: true, passive: true });
  }
  for (const type of ['animationend', 'animationcancel', 'transitionend', 'transitioncancel']) {
    addEventListener(type, (e) => { if (moving.delete(e.target)) schedule(); }, { capture: true, passive: true });
  }
  window[key] = {
    place(s, b, ht) { side = s; bottom = b; height = ht; on = true; schedule(); },
    stop() { on = false; if (reported) send(marker + 0); reported = 0; },
  };
  schedule();
}"#;

/// The dodge script for the toolbar's band: `side` of the width in from
/// each side, `bottom` above the page's bottom edge and `height` tall, in
/// device pixels. Runs in a page's main frame; once in a document, running
/// it again moves the band.
pub fn dodge_script(side: f32, bottom: f32, height: f32) -> String {
    format!(
        "({PAGE_SCRIPT})({}, {side}, {bottom}, {height}, {MOST}, {THROTTLE_MS});",
        serde_json::to_string(MARKER).unwrap_or_default(),
    )
}

/// Ends the dodge script in a document.
pub fn stop_script() -> String {
    format!(
        "window[Symbol.for({})]?.stop();",
        serde_json::to_string(MARKER).unwrap_or_default(),
    )
}

/// A page's report, if `message` is one: how far up from its bottom edge
/// what it keeps there under the toolbar reaches, in device pixels.
pub fn report(message: &str) -> Option<f32> {
    message
        .strip_prefix(MARKER)?
        .parse::<f32>()
        .ok()
        .filter(|lift| lift.is_finite() && *lift >= 0.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn hides_while_reading_down_and_shows_going_back_up() {
        let mut hiding = Hiding::default();
        assert!(!hiding.read(Reading::Down(10.)));
        assert!(hiding.read(Reading::Down(20.)));
        assert!(hiding.hidden());
        // Back up, but not far enough; then down again starts over.
        assert!(!hiding.read(Reading::Up(10.)));
        assert!(!hiding.read(Reading::Down(5.)));
        assert!(!hiding.read(Reading::Up(20.)));
        assert!(hiding.read(Reading::Up(10.)));
        assert!(!hiding.hidden());
        assert!(hiding.read(Reading::Typed));
        assert!(hiding.read(Reading::Edge(Position::Bottom)));
        assert!(hiding.read(Reading::Typed));
        assert!(hiding.show());
        assert!(!hiding.show());
    }

    #[test]
    fn reads_keys() {
        assert_eq!(reading_for_key("a", false, false), Some(Reading::Typed));
        assert_eq!(reading_for_key("a", false, true), None);
        assert_eq!(reading_for_key("shift", true, false), None);
        assert_eq!(reading_for_key("space", false, false), Some(Reading::Down(KEY_TRAVEL)));
        assert_eq!(reading_for_key("space", true, false), Some(Reading::Up(KEY_TRAVEL)));
        assert_eq!(reading_for_key("pageup", false, false), Some(Reading::Up(KEY_TRAVEL)));
        assert!(Hiding::default().read(reading_for_key("end", false, false).unwrap()));
    }

    #[test]
    fn tweens_to_where_it_heads() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut tween = Tween::new(48.);
        assert_eq!(tween.at(48., motion::RESIZE, start, false), 48.);
        assert!(!tween.moving(start));
        assert_eq!(tween.at(-100., motion::CLOSE, start, false), 48.);
        // Linear: halfway at half its 10 frames.
        let midway = tween.at(-100., motion::CLOSE, ms(30), false);
        assert!((midway + 26.).abs() < 2., "{midway}");
        assert!(tween.moving(ms(30)));
        assert_eq!(tween.at(-100., motion::CLOSE, ms(61), false), -100.);
        assert!(!tween.moving(ms(61)));
        // Turning back starts from where it is.
        tween.at(48., motion::OPEN, ms(1000), false);
        let turned = tween.at(0., motion::RESIZE, ms(1030), false);
        assert!(turned > -100. && turned < 48.);
        // With reduced motion, it's there at once.
        assert_eq!(tween.at(200., motion::OPEN, ms(1030), true), 200.);
    }

    #[test]
    fn morphs_one_step_after_the_other() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut morph = Morph::new(false);
        let small = Shape { width: 0., small: 1., full: 0. };
        assert_eq!(morph.at(false, start, false), small);
        // Growing: wider, the site fading out, the toolbar not yet in.
        assert_eq!(morph.at(true, start, false), small);
        let growing = morph.at(true, ms(50), false);
        assert!(growing.width > 0. && growing.width < 1. && growing.small < 1. && growing.full == 0.);
        // Full width at 97 ms; then the toolbar fades in.
        let wide = morph.at(true, ms(98), false);
        assert_eq!((wide.width, wide.small, wide.full), (1., 0., 0.));
        assert!(morph.moving(ms(98)));
        let fading_in = morph.at(true, ms(128), false);
        assert!(fading_in.full > 0. && fading_in.full < 1.);
        assert_eq!(morph.at(true, ms(160), false), Shape { width: 1., small: 0., full: 1. });
        assert!(!morph.moving(ms(160)));
        // Shrinking: the toolbar fades out at full width first.
        let fading_out = morph.at(false, ms(1000), false);
        assert_eq!(fading_out.width, 1.);
        let fading_out = morph.at(false, ms(1030), false);
        assert!(fading_out.full < 1. && fading_out.width == 1.);
        let faded = morph.at(false, ms(1061), false);
        assert_eq!((faded.width, faded.full), (1., 0.));
        let narrowing = morph.at(false, ms(1100), false);
        assert!(narrowing.width < 1. && narrowing.small > 0.);
        assert_eq!(morph.at(false, ms(1200), false), small);
        // Back to full halfway down: it widens from where it is.
        morph.at(true, ms(2000), false);
        morph.at(false, ms(2100), false);
        morph.at(false, ms(2161), false);
        let half = morph.at(false, ms(2180), false).width;
        let back = morph.at(true, ms(2180), false);
        assert_eq!(back.width, half);
        assert!(morph.at(true, ms(2200), false).width > half);
        // With reduced motion, at once.
        assert_eq!(morph.at(false, ms(3000), true).full, 0.);
        assert_eq!(morph.at(false, ms(3000), true), small);
    }

    #[test]
    fn reads_reports() {
        assert_eq!(report("\u{1}brwsr-dodge:120"), Some(120.));
        assert_eq!(report("\u{1}brwsr-dodge:-3"), None);
        assert_eq!(report("\u{1}brwsr-audio:{}"), None);
        assert!(dodge_script(0.15, 96., 84.).contains("brwsr-dodge"));
    }
}
