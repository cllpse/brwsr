//! How the toolbar at the bottom keeps out of the page's way, as chosen at
//! brwsr://settings (`settings::Bottom`). Floating over the page, it covers
//! a band near the window's bottom edge: where chat apps keep their message
//! fields, sites their cookie banners, and video players their controls.
//!
//! - Hidden while reading: [`Hiding`] follows the reader's input in the
//!   page, as mobile browsers do. Moving down the page or typing in it hides
//!   the toolbar; moving back up, or pointing at the window's bottom edge,
//!   shows it. brwsr forwards every wheel event and key, so it sees the
//!   direction even where a page scrolls a panel of its own.
//! - Told to pages: Chromium's DevTools sets the safe-area insets CSS reads
//!   with `env(safe-area-inset-bottom)` ([`safe_area_message`]), as phones
//!   report their home bar. Pages made for phones keep their bars and fields
//!   above it. Tested on CEF 158 (2026-12-09): a page's
//!   `padding-bottom: env(safe-area-inset-bottom)` went from 0 to the inset,
//!   with or without `viewport-fit=cover`.
//! - Out of the way: a script in each page's main frame ([`dodge_script`])
//!   finds what the page keeps at its bottom under the toolbar and reports
//!   how far up it reaches, through the console as `audio.rs`'s does. The
//!   toolbar rises above it.
//! - Small until used is drawn by the toolbar itself (`Browser::render`).
//!
//! [`Slide`] moves the toolbar between its places.

use crate::motion;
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
    /// Pointed at the window's bottom edge.
    Edge,
}

/// How far the page has to move one way before the toolbar follows: less
/// than one notch of a mouse wheel (40 px, see `WebView`'s `on_scroll`), so
/// a notch is enough, more than a touchpad's stray drift.
pub const TRAVEL: f32 = 24.;

/// What a key that scrolls counts for: enough on its own.
pub const KEY_TRAVEL: f32 = TRAVEL;

/// How near the window's bottom edge the pointer brings a hidden toolbar
/// back: under where the toolbar shows, so what it then covers isn't what
/// the pointer is on.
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
            Reading::Edge => false,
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

/// A place the toolbar heads for, moving as tabs trade widths
/// ([`motion::RESIZE`]).
pub struct Slide {
    from: f32,
    to: f32,
    started: Option<Instant>,
}

impl Slide {
    pub fn new(at: f32) -> Self {
        Self { from: at, to: at, started: None }
    }

    /// Heads for `to`, from where it is now. Returns where that is.
    pub fn at(&mut self, to: f32, now: Instant, reduce_motion: bool) -> f32 {
        if to != self.to {
            self.from = self.value(now);
            self.to = to;
            self.started = (!reduce_motion).then_some(now);
        }
        self.value(now)
    }

    /// Still on its way: draw again next frame.
    pub fn moving(&self, now: Instant) -> bool {
        self.started.is_some_and(|started| !motion::RESIZE.done(now - started))
    }

    fn value(&self, now: Instant) -> f32 {
        match self.started {
            Some(started) if !motion::RESIZE.done(now - started) => {
                self.from + (self.to - self.from) * motion::RESIZE.at(now - started)
            }
            _ => self.to,
        }
    }
}

/// The DevTools message that tells a page how much of its bottom the
/// toolbar covers, in CSS pixels; 0 tells it nothing is (as without the
/// override: desktop pages read 0).
pub fn safe_area_message(bottom: u32) -> String {
    format!(
        r#"{{"id":2,"method":"Emulation.setSafeAreaInsetsOverride","params":{{"insets":{{"top":0,"topMax":0,"left":0,"leftMax":0,"right":0,"rightMax":0,"bottom":{bottom},"bottomMax":{bottom}}}}}}}"#
    )
}

/// Starts the dodge script's messages on the console.
const MARKER: &str = "\u{1}brwsr-dodge:";

/// How tall a box the toolbar rises above, at most, as a share of the
/// page's height: a full-height layout, a modal's backdrop or a map isn't
/// one to rise above.
const MOST: f32 = 0.4;

/// How often, at most, the script looks again after the page changed, in
/// milliseconds.
const THROTTLE_MS: u32 = 150;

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
/// It looks again, at most every `throttle` ms, as the page changes,
/// scrolls, resizes or moves focus. Run again, it takes a new band;
/// `stop()` on `window[Symbol.for(marker)]` ends it.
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

  const check = () => {
    timer = 0;
    if (!on || document.hidden) return;
    const dpr = devicePixelRatio, w = innerWidth, h = innerHeight;
    const top = h - (bottom + height) / dpr, low = h - bottom / dpr;
    const left = w * side, right = w * (1 - side);
    let reach = 0;
    const seen = new Set();
    for (const fx of [0.02, 0.25, 0.5, 0.75, 0.98]) {
      for (const fy of [0.1, 0.5, 0.9]) {
        const hit = document.elementFromPoint(left + (right - left) * fx, top + (low - top) * fy);
        if (!hit || seen.has(hit)) continue;
        seen.add(hit);
        let box = null;
        for (let a = hit; a && a.nodeType === 1 && a !== document.body; a = a.parentElement) {
          const rect = a.getBoundingClientRect();
          if (rect.height > h * most) break;
          box = rect;
        }
        if (box && stays(hit)) reach = Math.max(reach, h - box.top);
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
  };
  const schedule = () => { if (on && !timer) timer = setTimeout(check, throttle); };

  new MutationObserver(schedule).observe(document, {
    childList: true, subtree: true, attributes: true,
    attributeFilter: ['class', 'style', 'hidden', 'open'],
  });
  for (const type of ['scroll', 'resize', 'focusin', 'focusout', 'transitionend', 'animationend', 'visibilitychange', 'load']) {
    addEventListener(type, schedule, { capture: true, passive: true });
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
        assert!(hiding.read(Reading::Edge));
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
    fn slides_to_where_it_heads() {
        let start = Instant::now();
        let mut slide = Slide::new(48.);
        assert_eq!(slide.at(48., start, false), 48.);
        assert!(!slide.moving(start));
        assert_eq!(slide.at(-100., start, false), 48.);
        let midway = slide.at(-100., start + Duration::from_millis(30), false);
        assert!(midway < 48. && midway > -100.);
        assert!(slide.moving(start + Duration::from_millis(30)));
        assert_eq!(slide.at(-100., start + Duration::from_secs(1), false), -100.);
        assert!(!slide.moving(start + Duration::from_secs(1)));
        // Turning back starts from where it is.
        let later = start + Duration::from_secs(2);
        slide.at(48., later, false);
        let turned = slide.at(0., later + Duration::from_millis(30), false);
        assert!(turned > -100. && turned < 48.);
        // With reduced motion, it's there at once.
        assert_eq!(slide.at(200., later, true), 200.);
    }

    #[test]
    fn reads_reports() {
        assert_eq!(report("\u{1}brwsr-dodge:120"), Some(120.));
        assert_eq!(report("\u{1}brwsr-dodge:-3"), None);
        assert_eq!(report("\u{1}brwsr-audio:{}"), None);
        assert!(dodge_script(0.15, 96., 84.).contains("brwsr-dodge"));
        assert!(safe_area_message(75).contains(r#""bottom":75,"bottomMax":75"#));
    }
}
