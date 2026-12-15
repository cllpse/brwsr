//! Which tabs are playing sound, for the speaker on inactive tabs (and
//! which show a playing video, for the window's idle inhibitor: see
//! `video.rs` for Blink's rule). One script watches both, so a frame
//! does not patch `play()`, listen, and poll twice.
//!
//! CEF doesn't say whether a browser is audible, as Chrome's tab strip
//! knows (its `CefAudioHandler` takes the sound over and mutes it). So a
//! script in every frame watches what can make sound and reports through
//! the console, as the ad blocker's does:
//!
//! - Media elements (`<video>`, `<audio>`, `new Audio()`): playing, not
//!   muted, volume above zero, and decoding audio (a video without sound
//!   decodes none). For a stream (`srcObject`, as in calls): one with a live
//!   audio track.
//! - Web Audio: what's connected to a context's speakers is also fed to an
//!   analyser, and counts while its output isn't silent. A context that's
//!   merely running (chat apps keep one for notification sounds) doesn't.
//!
//! A frame reports right away when it starts making sound, and after
//! [`LINGER`] of silence when it stops, so the speaker doesn't flicker
//! between sounds (Chrome waits about as long). A tab is audible while any
//! of its frames is. A frame that loads a new document starts silent.
//! Its report carries `video` too (see `video.rs`).

use cef::*;
use std::collections::HashSet;

/// Starts the page script's messages on the console.
const MARKER: &str = "\u{1}brwsr-audio:";

/// How long a frame stays audible after its sound stops, in milliseconds.
const LINGER: u32 = 1500;

/// Installed once per document: `(marker, frame, linger)`.
const PAGE_SCRIPT: &str = r#"(marker, frame, linger) => {
  const key = Symbol.for(marker);
  if (window[key]) return;
  window[key] = true;
  const send = console.debug.bind(console);
  const media = new Set();
  const videos = new Set();
  const analysers = new Map();
  let reported = false, videoReported = false, quietSince = 0, timer = 0;

  const hasAudio = (m) => m.srcObject
    ? (m.srcObject.getAudioTracks?.() ?? []).some((t) => t.enabled && t.readyState === 'live')
    : m.webkitAudioDecodedByteCount > 0;
  const playing = (m) => !m.paused && !m.ended && !m.muted && m.volume > 0;
  // One buffer for every analyser's samples, rather than one each check.
  let samples = null;
  const loud = (context, analyser) => {
    if (context.state !== 'running') return false;
    if (samples?.length !== analyser.fftSize) samples = new Float32Array(analyser.fftSize);
    analyser.getFloatTimeDomainData(samples);
    for (let i = 0; i < samples.length; i++) if (Math.abs(samples[i]) > 1e-4) return true;
    return false;
  };

  // Whether each video was last seen over 75% in view and over a fifth
  // of the viewport (Blink's wake-lock rule, see video.rs).
  const big = new WeakMap();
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

  const check = () => {
    timer = 0;
    let audible = false, counts = false, busy = false;
    for (const m of media) {
      if (m.paused || m.ended) { if (!m.isConnected) media.delete(m); continue; }
      busy = true;
      if (playing(m) && hasAudio(m)) audible = true;
    }
    for (const v of videos) {
      if (v.paused || v.ended) {
        if (!v.isConnected) { videos.delete(v); seen.unobserve(v); sized.unobserve(v); }
        continue;
      }
      busy = true;
      if ((playing(v) && hasAudio(v)) || big.get(v)) counts = true;
    }
    for (const [context, analyser] of analysers) {
      if (context.state === 'closed') { analysers.delete(context); continue; }
      if (context.state === 'running') busy = true;
      if (loud(context, analyser)) audible = true;
    }
    const now = performance.now();
    if (audible) quietSince = 0;
    else if (reported && !quietSince) quietSince = now;
    const report = audible || (reported && now - quietSince < linger);
    if (report !== reported || counts !== videoReported) {
      reported = report;
      videoReported = counts;
      send(marker + JSON.stringify({ frame, audible: report, video: counts }));
    }
    // Keep looking while something plays or the speaker lingers: audio is
    // decoded, and Web Audio heard, only after playing starts.
    if (busy || reported) timer = setTimeout(check, 500);
  };
  const soon = () => { if (!timer) timer = setTimeout(check, 50); };

  const add = (m) => {
    media.add(m);
    if (m instanceof HTMLVideoElement && !videos.has(m)) {
      videos.add(m);
      seen.observe(m);
      sized.observe(m);
    }
    soon();
  };
  // Elements in the document, as their events pass by.
  const watch = (event) => {
    if (event.target instanceof HTMLMediaElement) add(event.target);
  };
  for (const type of ['play', 'playing', 'pause', 'ended', 'volumechange', 'emptied']) {
    document.addEventListener(type, watch, true);
  }
  // Elements that never join it (new Audio()).
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function (...args) {
    add(this);
    return play.apply(this, args);
  };
  // What's connected to a context's speakers.
  const Node = window.AudioNode?.prototype;
  if (Node) {
    const connect = Node.connect;
    Node.connect = function (target, ...rest) {
      const result = connect.call(this, target, ...rest);
      try {
        const context = this.context;
        if (target instanceof AudioDestinationNode && !(context instanceof OfflineAudioContext)) {
          let analyser = analysers.get(context);
          if (!analyser) {
            analyser = context.createAnalyser();
            analysers.set(context, analyser);
            context.addEventListener('statechange', soon);
          }
          connect.call(this, analyser);
          soon();
        }
      } catch {}
      return result;
    };
  }
  addEventListener('pagehide', () => {
    if (reported || videoReported) send(marker + JSON.stringify({ frame, audible: false, video: false }));
    reported = false;
    videoReported = false;
  });
}
"#;

/// The script that watches for sound in the document `frame` started
/// loading, at `url`. For `client::LoadScripts`.
pub fn load_script(frame: &Frame, url: &str) -> Option<String> {
    if !(url.starts_with("http:") || url.starts_with("https:") || url.starts_with("file:")) {
        return None;
    }
    Some(format!(
        "({PAGE_SCRIPT})({}, {}, {LINGER});",
        json(MARKER),
        json(CefString::from(&frame.identifier()).to_string()),
    ))
}

/// A frame's report, if `message` is one: the frame, whether it's
/// audible, and whether its video counts for the idle inhibitor (see
/// `video.rs`). One message carries both, as one script watches both.
#[derive(Debug, PartialEq)]
pub struct Report {
    pub frame: String,
    pub audible: bool,
    pub video: bool,
}

pub fn report(message: &str) -> Option<Report> {
    let report: serde_json::Value = serde_json::from_str(message.strip_prefix(MARKER)?).ok()?;
    Some(Report {
        frame: report["frame"].as_str()?.to_string(),
        audible: report["audible"].as_bool()?,
        // Left out, as by a script from before it watched video: none.
        video: report["video"].as_bool().unwrap_or(false),
    })
}

/// The frames of one browser that are making sound.
#[derive(Default)]
pub struct Audible(HashSet<String>);

impl Audible {
    /// Notes a frame's report.
    pub fn set(&mut self, frame: String, audible: bool) {
        if audible {
            self.0.insert(frame);
        } else {
            self.0.remove(&frame);
        }
    }

    /// `frame` loads a new document: silent until it says otherwise. A main
    /// frame's new document replaces its subframes too.
    pub fn loading(&mut self, frame: &str, main: bool) {
        if main {
            self.0.clear();
        } else {
            self.0.remove(frame);
        }
    }

    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }
}

fn json(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports() {
        let message = format!("{MARKER}{{\"frame\":\"7-ABC\",\"audible\":true,\"video\":false}}");
        assert_eq!(report(&message), Some(Report { frame: "7-ABC".into(), audible: true, video: false }));
        // A silent video that counts comes in the same message, which the
        // video watcher once sent under a marker of its own.
        let message = format!("{MARKER}{{\"frame\":\"7-ABC\",\"audible\":false,\"video\":true}}");
        assert_eq!(report(&message), Some(Report { frame: "7-ABC".into(), audible: false, video: true }));
        assert_eq!(report("hello"), None);
        assert_eq!(report(&format!("{MARKER}nonsense")), None);
    }

    #[test]
    fn the_script_reports_video_under_this_marker() {
        // `report` is the only reader of the script's messages: video
        // reports sent any other way never reach the idle inhibitor.
        assert!(PAGE_SCRIPT.contains("send(marker + JSON.stringify({ frame, audible: report, video: counts }))"));
        assert!(PAGE_SCRIPT.contains("send(marker + JSON.stringify({ frame, audible: false, video: false }))"));
    }

    #[test]
    fn a_tab_is_audible_while_any_frame_is() {
        let mut audible = Audible::default();
        audible.set("sub".into(), true);
        audible.set("main".into(), true);
        audible.set("main".into(), false);
        assert!(audible.any());
        audible.loading("sub", false);
        assert!(!audible.any());
        audible.set("sub".into(), true);
        audible.loading("main", true);
        assert!(!audible.any());
    }
}
