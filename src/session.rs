//! The tabs open in the window, kept in `<data>/session.json` as they
//! change, so that the next start can open them again: Ctrl+Shift+T reopens
//! them all once the tabs closed since the start are reopened, as in Chrome,
//! and `Toggle::RestoreTabs` opens them as brwsr starts (see `browser.rs`).
//!
//! Saved as they change rather than as the window closes, so that they
//! outlast a crash, and a window closed by the compositor, which brwsr isn't
//! asked about first.

use serde::{Deserialize, Serialize};

const FILE: &str = "session.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// The tabs' pages, left to right. Tabs without a page aren't kept.
    pub tabs: Vec<String>,
    /// Which of them was in front.
    pub active: usize,
}

impl Session {
    /// The session of tabs showing `urls`, the one at `active` in front;
    /// empty URLs are tabs without a page, left out.
    pub fn new<'a>(urls: impl IntoIterator<Item = &'a str>, active: usize) -> Self {
        let mut tabs = Vec::new();
        let mut front = 0;
        for (ix, url) in urls.into_iter().enumerate() {
            // DevTools can't load again without its page.
            if url.is_empty() || crate::client::is_dev_tools(url) {
                continue;
            }
            if ix <= active {
                front = tabs.len();
            }
            tabs.push(url.to_string());
        }
        Self { tabs, active: front }
    }

    /// What the last run left, if it left any tabs; incognito has none.
    pub fn last() -> Option<Self> {
        if crate::incognito::on() {
            return None;
        }
        let session: Self = crate::library::read(FILE);
        (!session.tabs.is_empty()).then(|| Self {
            active: session.active.min(session.tabs.len() - 1),
            ..session
        })
    }

    /// Saves the tabs, except incognito's, which aren't kept.
    pub fn save(&self) {
        if !crate::incognito::on() {
            crate::library::write(FILE, self);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_tabs_without_a_page() {
        let session = Session::new(["https://a.example/", "", "https://c.example/"], 2);
        assert_eq!(session.tabs, ["https://a.example/", "https://c.example/"]);
        assert_eq!(session.active, 1);
        // The tab in front without a page: the one before it is kept as in
        // front.
        assert_eq!(Session::new(["https://a.example/", ""], 1).active, 0);
        assert_eq!(Session::new(["", "https://b.example/"], 0).active, 0);
    }

    #[test]
    fn reads_what_later_versions_add() {
        let session: Session =
            serde_json::from_str(r#"{"tabs":["https://a.example/"],"active":0,"windows":[]}"#).unwrap();
        assert_eq!(session.tabs, ["https://a.example/"]);
    }
}
