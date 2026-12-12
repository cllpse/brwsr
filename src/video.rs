//! Which tabs show a playing video, so the window keeps the display awake
//! while the tab in front does, as Chrome's window does.
//!
//! Chromium takes a wake lock while a video plays (Blink's
//! `VideoWakeLock`), and Chrome hands it to the compositor as an idle
//! inhibitor on the window showing the video. A
//! script in every frame applies Blink's rule and reports through the
//! console, as the sound watcher's does (`audio.rs`), and the window holds an
//! inhibitor while its tab in front has a frame whose video counts
//! (`subsurface::KeepAwake`). The compositor then shows the window as
//! keeping the display awake (Hyprland's `inhibitingIdle`), as it shows
//! Chrome's, and window rules that read that work for brwsr too. Chromium,
//! drawing into the window, holds an inhibitor of its own for a playing
//! video as well, but loses it for good once its tab has been hidden, even
//! with the video playing in front again (see docs/how-it-works.md).
//!
//! Blink's rule (`VideoWakeLock::ShouldBeActive`): a `<video>` that plays,
//! on a visible page, and is either audible or else over 75% in view and
//! over a fifth of the viewport. Here the window asks that the tab be in
//! front instead of that its page be visible: Chromium is told a window's
//! pages are hidden while the window is (`WebView::tell_hidden`), and a
//! window on another workspace would otherwise come back without its
//! inhibitor, for as long as the script takes to report. A cross-origin
//! frame can't read the viewport, so its videos are measured against the
//! screen, which is the same size here: `RenderHandler::screen_info` leaves
//! the screen's rectangle empty, and CEF then uses the view's.

use cef::*;

/// Starts the page script's messages on the console.
const MARKER: &str = "\u{1}brwsr-video:";

/// Installed once per document: `(marker, frame)`.
const PAGE_SCRIPT: &str = r#"(marker, frame) => {
  const key = Symbol.for(marker);
  if (window[key]) return;
  window[key] = true;
  const send = console.debug.bind(console);
  const videos = new Set();
  // Whether each video was last seen over 75% in view and over a fifth of
  // the viewport.
  const big = new WeakMap();
  let reported = false, timer = 0;

  const audible = (v) => !v.muted && v.volume > 0 && (v.srcObject
    ? (v.srcObject.getAudioTracks?.() ?? []).some((t) => t.enabled && t.readyState === 'live')
    : v.webkitAudioDecodedByteCount > 0);

  const check = () => {
    timer = 0;
    let counts = false, busy = false;
    for (const v of videos) {
      if (v.paused || v.ended) {
        if (!v.isConnected) { videos.delete(v); seen.unobserve(v); sized.unobserve(v); }
        continue;
      }
      busy = true;
      if (audible(v) || big.get(v)) counts = true;
    }
    if (counts !== reported) {
      reported = counts;
      send(marker + JSON.stringify({ frame, video: counts }));
    }
    // Keep looking while a video plays: its sound is decoded only after it
    // starts, and one taken out of the document pauses without an event the
    // document hears.
    if (busy) timer = setTimeout(check, 500);
  };
  const soon = () => { clearTimeout(timer); timer = setTimeout(check, 50); };

  const seen = new IntersectionObserver((entries) => {
    for (const e of entries) {
      const root = e.rootBounds ?? { width: screen.width, height: screen.height };
      const area = e.intersectionRect.width * e.intersectionRect.height;
      big.set(e.target, e.intersectionRatio > 0.75 && area > 0.2 * root.width * root.height);
    }
    soon();
  }, { threshold: [0, 0.25, 0.5, 0.75, 1] });
  // A video wholly in view stays at the same ratio as it or the viewport
  // changes size (fullscreen, a smaller player, a resized window), so no
  // threshold is crossed: observing it again reports it afresh.
  const measure = (v) => { seen.unobserve(v); seen.observe(v); };
  const sized = new ResizeObserver((entries) => { for (const e of entries) measure(e.target); });
  addEventListener('resize', () => videos.forEach(measure));

  const add = (v) => {
    if (!(v instanceof HTMLVideoElement)) return;
    if (!videos.has(v)) { videos.add(v); seen.observe(v); sized.observe(v); }
    soon();
  };
  // Videos in the document, as their events pass by.
  for (const type of ['play', 'playing', 'pause', 'ended', 'volumechange', 'emptied']) {
    document.addEventListener(type, (event) => add(event.target), true);
  }
  // Videos whose events the document doesn't hear: played from script out of
  // it, or in a shadow root. Whatever `play` media elements have when called,
  // so the sound watcher's still sees them.
  const media = HTMLMediaElement.prototype;
  HTMLVideoElement.prototype.play = function (...args) {
    add(this);
    return media.play.apply(this, args);
  };
  addEventListener('pagehide', () => {
    if (reported) send(marker + JSON.stringify({ frame, video: false }));
    reported = false;
  });
}"#;

/// Starts watching for video in the document `frame` started loading.
/// Call from `on_load_start`.
pub fn on_load_start(frame: &mut Frame) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http:") || url.starts_with("https:") || url.starts_with("file:")) {
        return;
    }
    let script = format!(
        "({PAGE_SCRIPT})({}, {});",
        json(MARKER),
        json(CefString::from(&frame.identifier()).to_string()),
    );
    frame.execute_java_script(Some(&script.as_str().into()), Some(&url.as_str().into()), 0);
}

/// A frame's report, if `message` is one: the frame, and whether its video
/// counts.
pub fn report(message: &str) -> Option<(String, bool)> {
    let report: serde_json::Value = serde_json::from_str(message.strip_prefix(MARKER)?).ok()?;
    Some((report["frame"].as_str()?.to_string(), report["video"].as_bool()?))
}

/// The frames of one browser whose video counts, kept as the audible ones
/// are: a tab counts while any of its frames does, and a frame loading a new
/// document starts without.
pub type Playing = crate::audio::Audible;

fn json(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports() {
        let message = format!("{MARKER}{{\"frame\":\"7-ABC\",\"video\":true}}");
        assert_eq!(report(&message), Some(("7-ABC".into(), true)));
        assert_eq!(report("hello"), None);
        assert_eq!(report(&format!("{MARKER}nonsense")), None);
        // The sound watcher's reports aren't this one's.
        assert_eq!(report("\u{1}brwsr-audio:{\"frame\":\"7-ABC\",\"audible\":true}"), None);
    }
}
