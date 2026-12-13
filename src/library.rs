//! History and bookmarks, kept in `<data>/browser/history.json` and
//! `bookmarks.json`, and shown at brwsr://history and brwsr://bookmarks
//! (see `pages.rs`). GPUI's thread records visits and toggles bookmarks; CEF's
//! IO thread reads them for the pages and deletes what a page asks to.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

/// The most pages history keeps; the least recently visited go first.
const HISTORY_LIMIT: usize = 10_000;

/// How long history keeps a page after its last visit: 90 days, as Chrome
/// keeps history.
const HISTORY_DAYS: u64 = 90;
const KEEP_FOR: u64 = HISTORY_DAYS * 24 * 60 * 60 * 1000;

/// How many of a page's latest visits it keeps the times of (as Chromium
/// scores up to its last 10 visits).
const RECENT_VISITS: usize = 10;

const HISTORY_FILE: &str = "history.json";
const BOOKMARKS_FILE: &str = "bookmarks.json";

/// A page in history, once per URL.
#[derive(Clone, Serialize, Deserialize)]
pub struct Visited {
    pub url: String,
    pub title: String,
    /// The first and the last visit, in milliseconds since the Unix epoch.
    pub first: u64,
    pub last: u64,
    pub visits: u32,
    /// How many visits came from the address field: typed, or picked from
    /// its suggestions.
    #[serde(default)]
    pub typed: u32,
    /// The latest visits' times, oldest first (up to `RECENT_VISITS`).
    #[serde(default)]
    pub recent: Vec<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// When it was added, in milliseconds since the Unix epoch.
    pub added: u64,
}

pub struct Library {
    /// The least recently visited first.
    pub history: Vec<Visited>,
    /// The oldest first.
    pub bookmarks: Vec<Bookmark>,
    /// Whether history's changes are saved (not in tests, nor incognito).
    persist: bool,
    /// Whether bookmarks' changes are saved (not in tests), and the time of
    /// their file as last read or saved here.
    keep_bookmarks: bool,
    bookmarks_time: Option<SystemTime>,
}

static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(|| {
    let mut library = Library {
        history: read(HISTORY_FILE),
        bookmarks: Vec::new(),
        // Incognito reads history, for suggestions, but saves none (see
        // incognito.rs). Its bookmarks are saved, as Chrome's are.
        persist: !crate::incognito::on(),
        keep_bookmarks: true,
        bookmarks_time: None,
    };
    library.refresh_bookmarks();
    library.expire(now());
    Mutex::new(library)
});

/// History and bookmarks, loaded on first use, with bookmarks read again if
/// the other brwsr saved them since (an ordinary and an incognito brwsr run
/// side by side, and either may add or remove one): so the star and the
/// bookmarks page show them, and a change here starts from them rather than
/// saving them away. Looking at the file's time takes a few microseconds.
pub fn lock() -> MutexGuard<'static, Library> {
    let mut library = LIBRARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    library.refresh_bookmarks();
    library
}

fn file_time(name: &str) -> Option<SystemTime> {
    fs::metadata(path(name)).and_then(|file| file.modified()).ok()
}

impl Library {
    /// Records a visit to `url`, `typed` if it came from the address field.
    pub fn visit(&mut self, url: &str, title: &str, typed: bool) {
        let now = now();
        let mut entry = match self.history.iter().position(|entry| entry.url == url) {
            Some(ix) => {
                let mut entry = self.history.remove(ix);
                entry.last = now;
                entry.visits += 1;
                if !title.is_empty() {
                    entry.title = title.to_string();
                }
                entry
            }
            None => Visited {
                url: url.to_string(),
                title: title.to_string(),
                first: now,
                last: now,
                visits: 1,
                typed: 0,
                recent: Vec::new(),
            },
        };
        entry.typed += typed as u32;
        entry.recent.push(now);
        let extra = entry.recent.len().saturating_sub(RECENT_VISITS);
        entry.recent.drain(..extra);
        self.history.push(entry);
        let extra = self.history.len().saturating_sub(HISTORY_LIMIT);
        self.history.drain(..extra);
        self.save_history();
        self.expire(now);
    }

    /// Drops the pages last visited more than `HISTORY_DAYS` before `now`:
    /// as brwsr starts, and as pages are visited, which finds them at the
    /// front, the least recently visited first.
    fn expire(&mut self, now: u64) {
        let old = self.history.iter().take_while(|entry| entry.last + KEEP_FOR < now).count();
        if old > 0 {
            self.history.drain(..old);
            self.save_history();
            self.prune_favicons();
        }
    }

    /// The title of `url`, a page visited, came in or changed.
    pub fn retitle(&mut self, url: &str, title: &str) {
        if let Some(entry) = self.history.iter_mut().rev().find(|entry| entry.url == url)
            && !title.is_empty()
            && entry.title != title
        {
            entry.title = title.to_string();
            self.save_history();
        }
    }

    pub fn visited(&self, url: &str) -> Option<&Visited> {
        self.history.iter().find(|entry| entry.url == url)
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|bookmark| bookmark.url == url)
    }

    /// Bookmarks `url`, or removes its bookmark.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) {
        match self.bookmarks.iter().position(|bookmark| bookmark.url == url) {
            Some(ix) => {
                self.bookmarks.remove(ix);
            }
            None => self.bookmarks.push(Bookmark {
                url: url.to_string(),
                title: title.to_string(),
                added: now(),
            }),
        }
        self.save_bookmarks();
    }

    pub fn remove_history(&mut self, urls: &[String]) {
        self.history.retain(|entry| !urls.contains(&entry.url));
        self.save_history();
        self.prune_favicons();
    }

    pub fn remove_bookmarks(&mut self, urls: &[String]) {
        self.bookmarks.retain(|bookmark| !urls.contains(&bookmark.url));
        self.save_bookmarks();
        self.prune_favicons();
    }

    /// The hosts of history's pages and the bookmarks.
    pub fn hosts(&self) -> HashSet<String> {
        let urls = self.history.iter().map(|entry| &entry.url);
        urls.chain(self.bookmarks.iter().map(|bookmark| &bookmark.url))
            .filter_map(|url| url::Url::parse(url).ok()?.host_str().map(str::to_string))
            .collect()
    }

    /// Removed pages' sites keep their favicons only while other pages of
    /// theirs are left (see `favicons.rs`).
    fn prune_favicons(&self) {
        if self.persist {
            crate::favicons::lock().prune(&self.hosts());
        }
    }

    fn save_history(&self) {
        if self.persist {
            write(HISTORY_FILE, &self.history);
        }
    }

    fn save_bookmarks(&mut self) {
        if self.keep_bookmarks {
            write(BOOKMARKS_FILE, &self.bookmarks);
            self.bookmarks_time = file_time(BOOKMARKS_FILE);
        }
    }

    /// Reads the bookmarks again where their file's time isn't the one last
    /// read or saved here (see `lock`).
    fn refresh_bookmarks(&mut self) {
        if !self.keep_bookmarks {
            return;
        }
        let time = file_time(BOOKMARKS_FILE);
        if time != self.bookmarks_time {
            self.bookmarks_time = time;
            self.bookmarks = read(BOOKMARKS_FILE);
        }
    }
}

fn path(name: &str) -> PathBuf {
    crate::cef_app::data_dir().join(name)
}

/// What's saved in `name` (in the data folder), or the default if nothing
/// is. A file that can't be read is set aside (as `<name>.unreadable`)
/// rather than overwritten by the next save.
pub fn read<T: DeserializeOwned + Default>(name: &str) -> T {
    let path = path(name);
    let Ok(bytes) = fs::read(&path) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        eprintln!("brwsr: can't read {}: {error}", path.display());
        let _ = fs::rename(&path, path.with_extension("unreadable"));
        T::default()
    })
}

/// Saves `value` in `name` (in the data folder), replacing it whole.
pub fn write<T: Serialize + ?Sized>(name: &str, value: &T) {
    let path = path(name);
    let saving = path.with_extension("saving");
    let result = serde_json::to_vec(value)
        .map_err(|error| error.to_string())
        .and_then(|bytes| fs::write(&saving, bytes).map_err(|error| error.to_string()))
        .and_then(|()| fs::rename(&saving, &path).map_err(|error| error.to_string()));
    if let Err(error) = result {
        eprintln!("brwsr: can't save {}: {error}", path.display());
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[cfg(test)]
impl Library {
    pub fn in_memory() -> Self {
        Self {
            history: Vec::new(),
            bookmarks: Vec::new(),
            persist: false,
            keep_bookmarks: false,
            bookmarks_time: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_visits_once_per_page() {
        let mut library = Library::in_memory();
        library.visit("https://a.example/", "A", true);
        library.visit("https://b.example/", "", false);
        library.visit("https://c.example/", "C", false);
        // Titles can come in after other pages' visits.
        library.retitle("https://b.example/", "B");
        library.visit("https://a.example/", "A again", false);
        let urls: Vec<_> = library.history.iter().map(|entry| entry.url.as_str()).collect();
        assert_eq!(urls, ["https://b.example/", "https://c.example/", "https://a.example/"]);
        let a = library.visited("https://a.example/").unwrap();
        assert_eq!((a.visits, a.typed, a.recent.len(), a.title.as_str()), (2, 1, 2, "A again"));
        assert_eq!(library.visited("https://b.example/").unwrap().title, "B");
        library.remove_history(&["https://a.example/".to_string()]);
        assert!(library.visited("https://a.example/").is_none());
    }

    #[test]
    fn forgets_pages_after_90_days() {
        let mut library = Library::in_memory();
        library.visit("https://old.example/", "Old", false);
        library.visit("https://new.example/", "New", false);
        library.history[0].last -= KEEP_FOR + 1;
        library.expire(now());
        let urls: Vec<_> = library.history.iter().map(|entry| entry.url.as_str()).collect();
        assert_eq!(urls, ["https://new.example/"]);
    }

    #[test]
    fn toggles_bookmarks() {
        let mut library = Library::in_memory();
        library.toggle_bookmark("https://a.example/", "A");
        assert!(library.is_bookmarked("https://a.example/"));
        library.toggle_bookmark("https://a.example/", "A");
        assert!(!library.is_bookmarked("https://a.example/"));
    }
}
