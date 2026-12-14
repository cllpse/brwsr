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

/// Starts the page script's messages on the console.
const MARKER: &str = "\u{1}brwsr-video:";

/// The script that watches is `audio.rs`'s, reporting `video` with
/// `audible` in one message: two watchers patched `play()` and polled
/// separately in every frame.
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
