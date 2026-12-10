//! The toolbar displayed on top of the page at the top of the window
//! (`Toggle::OnTop` and `Position::Top` in `settings.rs`), and the room
//! pages make for it there.
//!
//! A page's top would start under the floating toolbar. Pages scroll under
//! it, but each is moved down by the toolbar's room first, the space from
//! the window's top edge to just below the toolbar, through a script in its
//! main frame (`PAGE_SCRIPT`, started at each load as the dodge script in
//! `floating.rs`, and as light: it looks only while the page is idle after
//! drawing, a point at a time, and not as inline styles change):
//!
//! - The document is padded at its top (`html`'s `padding-top`), and anchors
//!   and elements scrolled into view stop below the toolbar
//!   (`scroll-padding-top`), through a constructed style sheet that leaves
//!   the page's own markup alone.
//! - What padding doesn't move, as it's placed against the window or the
//!   document's top rather than after what's above it, is found under the
//!   toolbar's band and moved down by the room through its `top`: fixed
//!   elements (headers that stay put), sticky ones that stick to the
//!   window's top, and absolute ones placed against the document's top;
//!   each on its own, as moving one doesn't move what's fixed inside it
//!   (YouTube's header is fixed inside its absolute app). Frames that reach
//!   the window's bottom keep reaching it, shorter by the room, so an app
//!   still fits the window: fixed ones, and absolute ones in a page that
//!   can't be scrolled by hand (WhatsApp's), not a page's that grows with
//!   what it shows (YouTube's). They're looked for as the dodge
//!   script looks, as the page changes or scrolls, every 200 CSS pixels
//!   across (Wikipedia's sticky side columns, the narrowest seen, are
//!   wider) in two rows: 18 points in a window 2524 CSS pixels wide, where
//!   a look cost 11 ms on a YouTube video's page with 36 (0.3 ms a hit
//!   test; 0.02 ms on Wikipedia).
//! - A page that fills the window exactly, as apps do with `height: 100%` or
//!   `100vh`, would end below the window by the room: once the room is all
//!   that overflows, the document's box counts its padding in its height,
//!   and if that isn't enough, the body is kept to the window's height less
//!   the room.
//!
//! Pages laid out in other ways can still be under the toolbar, as with the
//! toolbar at the bottom.

use crate::floating::THROTTLE_MS;

/// The key the script keeps itself under in a page.
const MARKER: &str = "\u{1}brwsr-room";

/// Makes room for the toolbar in the page. Called with the room in device
/// pixels and the share of the width the toolbar leaves on each side; again
/// in the same document, it takes the new room (0 gives the page back its
/// own layout).
const PAGE_SCRIPT: &str = r#"(marker, room, side, throttle) => {
  const key = Symbol.for(marker);
  if (window[key]) { window[key].set(room, side); return; }
  const sheet = new CSSStyleSheet();
  const moved = new Map();
  let px = 0, fitted = 0, applied = '';

  const rules = () => {
    if (!px) return '';
    let css = `html{padding-top:${px}px!important;scroll-padding-top:${px}px!important}`;
    if (fitted > 0) css += 'html{box-sizing:border-box!important}';
    if (fitted > 1) css += `body{max-height:calc(100vh - ${px}px)!important;min-height:0!important}`;
    return css;
  };
  // A new sheet restyles the whole page: only when its rules change.
  const apply = () => {
    const css = rules();
    if (css !== applied) {
      applied = css;
      sheet.replaceSync(css);
    }
  };
  const adopt = () => {
    if (!document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
  };
  const inline = (e, name) => [e.style.getPropertyValue(name), e.style.getPropertyPriority(name)];
  const place = (e, m) => {
    e.style.setProperty('top', `${m.top + px}px`, 'important');
    if (m.bottom !== null) {
      e.style.setProperty('bottom', `${m.bottom}px`, 'important');
      e.style.setProperty('height', 'auto', 'important');
      e.style.setProperty('min-height', '0px', 'important');
    }
  };
  const restore = (e, m) => {
    for (const [name, [value, priority]] of Object.entries(m.saved)) e.style.setProperty(name, value, priority);
  };

  // Whether an element places what's fixed inside it, as a transform does.
  const holds = (s) => s.transform !== 'none' || s.filter !== 'none' || s.perspective !== 'none'
    || s.backdropFilter !== 'none' || /paint|layout|strict|content/.test(s.contain)
    || /transform|perspective|filter/.test(s.willChange);
  // Placed against the window or the document's top, so neither padding nor
  // moving what's around it moves it: fixed to the window, stuck to its
  // top, or absolute in the document.
  const pinned = (e) => {
    const style = getComputedStyle(e);
    const html = document.documentElement;
    if (style.position === 'fixed') {
      for (let a = e.parentElement; a && a !== html; a = a.parentElement) {
        if (holds(getComputedStyle(a))) return false;
      }
      return true;
    }
    if (style.position === 'sticky') {
      if (style.top === 'auto') return false;
      for (let a = e.parentElement; a && a !== document.body && a !== html; a = a.parentElement) {
        const overflow = getComputedStyle(a).overflowY;
        if (overflow !== 'visible' && overflow !== 'clip') return false;
      }
      return true;
    }
    if (style.position === 'absolute') {
      for (let a = e.parentElement; a && a !== html; a = a.parentElement) {
        const outer = getComputedStyle(a);
        if (outer.position !== 'static' || holds(outer)) return false;
      }
      return true;
    }
    return false;
  };
  // Whether the page can't be scrolled by hand, as an app's that fills the
  // window.
  const locked = () => [document.documentElement, document.body].some((e) => {
    const overflow = e ? getComputedStyle(e).overflowY : 'visible';
    return overflow === 'hidden' || overflow === 'clip';
  });
  // Moves it down, and if it's a frame that reaches the window's bottom
  // (fixed, or absolute in a page that can't be scrolled), keeps it
  // reaching it.
  const shift = (e) => {
    const was = moved.get(e);
    if (was && Math.abs(parseFloat(e.style.getPropertyValue('top')) - (was.top + px)) < 0.5) return;
    const style = getComputedStyle(e);
    const rect = e.getBoundingClientRect();
    const frame = style.position === 'fixed' || (style.position === 'absolute' && locked());
    const m = {
      saved: {
        top: inline(e, 'top'), bottom: inline(e, 'bottom'),
        height: inline(e, 'height'), 'min-height': inline(e, 'min-height'),
      },
      top: parseFloat(style.top) || 0,
      bottom: frame && rect.bottom >= innerHeight - 1 ? parseFloat(style.bottom) || 0 : null,
    };
    if (was) m.saved = was.saved;
    moved.set(e, m);
    place(e, m);
  };
  const fit = () => {
    const root = document.scrollingElement;
    if (!root || fitted > 1) return;
    const extra = root.scrollHeight - root.clientHeight;
    if (extra > 1 && extra <= px + 1) {
      fitted++;
      apply();
      fit();
    }
  };

  // A look over the toolbar's band, a point at a time (see `schedule`):
  // every 200 CSS pixels across, so narrow columns are found too
  // (Wikipedia's sticky side columns, the narrowest seen, are wider), in
  // two rows.
  function* look() {
    adopt();
    fit();
    const w = innerWidth, left = w * side, right = w * (1 - side);
    const across = Math.max(5, Math.ceil((right - left) / 200));
    const seen = new Set();
    for (const fy of [0.25, 0.75]) {
      for (let i = 0; i < across; i++) {
        const hit = document.elementFromPoint(left + (right - left) * (i + 0.5) / across, px * fy);
        for (let a = hit; a && a !== document.body && a !== document.documentElement; a = a.parentElement) {
          if (seen.has(a)) break;
          seen.add(a);
          // A page's element may not be styled as others are.
          try { if (pinned(a)) shift(a); } catch {}
        }
        yield;
      }
    }
  }
  // Looks once the page is idle after drawing, so its layout is done, and
  // only while it stays idle: a hit test costs up to 0.3 ms on a YouTube
  // video's page, so a look is spread over idle periods, a point at a time,
  // and never holds up a frame. Again at most every `throttle` ms as the
  // page changes or scrolls, and less often where looking costs more, so
  // it takes at most a twentieth of the page's time.
  let timer = 0, pass = null, again = false, cost = 0, last = 0;
  const step = (deadline) => {
    if (!px || document.hidden) { pass = null; return; }
    const began = performance.now();
    let done;
    do { done = pass.next().done; } while (!done && deadline.timeRemaining() > 1);
    cost += performance.now() - began;
    if (!done) { requestIdleCallback(step, { timeout: throttle }); return; }
    pass = null;
    last = cost;
    if (again) { again = false; schedule(); }
  };
  const schedule = () => {
    if (!px) return;
    if (pass) { again = true; return; }
    if (timer) return;
    timer = setTimeout(() => {
      timer = 0;
      if (!px || document.hidden) return;
      pass = look();
      cost = 0;
      requestIdleCallback(step, { timeout: throttle });
    }, Math.max(throttle, last * 20));
  };

  // Takes a new room, or the same again as the page resizes or zooms, which
  // changes what it is in CSS pixels.
  const set = (to, s) => {
    side = s;
    room = to;
    const next = Math.round(room / devicePixelRatio);
    if (next !== px) {
      px = next;
      if (!px) {
        for (const [e, m] of moved) restore(e, m);
        moved.clear();
        fitted = 0;
      } else {
        for (const [e, m] of moved) place(e, m);
      }
    }
    apply();
    adopt();
    schedule();
  };
  new MutationObserver(schedule).observe(document, {
    childList: true, subtree: true, attributes: true,
    attributeFilter: ['class', 'hidden', 'open'],
  });
  for (const type of ['scroll', 'resize', 'transitionend', 'animationend', 'visibilitychange', 'DOMContentLoaded', 'load']) {
    addEventListener(type, type === 'resize' ? () => set(room, side) : schedule, { capture: true, passive: true });
  }
  window[key] = { set };
  set(room, side);
}"#;

/// The script that makes `room` device pixels of room at the top of a page
/// for the toolbar, which leaves `side` of the width on each side. Runs in
/// a page's main frame; again in the same document, it changes the room.
pub fn room_script(room: f32, side: f32) -> String {
    format!(
        "({PAGE_SCRIPT})({}, {room}, {side}, {THROTTLE_MS});",
        serde_json::to_string(MARKER).unwrap_or_default(),
    )
}

/// Gives a page its own layout back, where the script made room.
pub fn stop_script() -> String {
    format!(
        "window[Symbol.for({})]?.set(0, 0);",
        serde_json::to_string(MARKER).unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_the_room_to_the_page() {
        let script = room_script(124., 0.15);
        assert!(script.ends_with(r#")("\u0001brwsr-room", 124, 0.15, 150);"#));
        assert!(stop_script().contains(r#"Symbol.for("\u0001brwsr-room")"#));
    }
}
