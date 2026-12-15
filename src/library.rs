//! History and bookmarks, kept in `<data>/browser/history.json` and
//! `bookmarks.json`, and shown at brwsr://history and brwsr://bookmarks
//! (see `pages.rs`). GPUI's thread records visits and toggles bookmarks; CEF's
//! IO thread reads them for the pages and deletes what a page asks to.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{
        LazyLock, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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

/// How long history waits after a change before it's saved, gathering the
/// changes meanwhile: a page's visit and its title coming in are saved
/// once, after the busy moment of the page loading. Saving it took 0.17 ms
/// at 937 pages, and would take 1.8 ms at `HISTORY_LIMIT` (2.4 MB; btrfs,
/// 2026-12-13), on a thread of its own rather than GPUI's.
const SAVE_HISTORY_AFTER: Duration = Duration::from_secs(1);

/// How often `lock` looks whether the other brwsr saved the bookmarks; a
/// change here always looks first. Each look takes a few microseconds, and
/// the toolbar takes the lock for its bookmark button each time it's drawn.
const LOOK_AT_BOOKMARKS_EVERY: Duration = Duration::from_millis(250);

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

/// One history slot, in a doubly linked list by recency: the least
/// recently visited first. A HashMap from address to slot makes a
/// visit a lookup and a relink, not a scan and a shift of the whole
/// history (10,000 pages at the limit).
struct Node {
    entry: Option<Visited>,
    prev: Option<usize>,
    next: Option<usize>,
}

pub struct Library {
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    live: usize,
    /// The oldest first.
    pub bookmarks: Vec<Bookmark>,
    /// Whether history's changes are saved (not in tests, nor incognito).
    persist: bool,
    /// Bumped on every history change: the prepared history for
    /// suggestions (see `suggest::cached`) is rebuilt when it moves.
    generation: u64,
    /// Bumped on every bookmarks change (here or read from disk): the
    /// toolbar's bookmarked mark is cached against it per frame.
    bookmarks_generation: u64,
    /// Whether bookmarks' changes are saved (not in tests), and the time of
    /// their file as last read or saved here, and when that was looked at.
    keep_bookmarks: bool,
    bookmarks_time: Option<SystemTime>,
    bookmarks_looked: Option<Instant>,
}

static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(|| {
    let mut library = Library::blank();
    library.load_history(read(HISTORY_FILE));
    // Incognito reads history, for suggestions, but saves none (see
    // incognito.rs). Its bookmarks are saved, as Chrome's are.
    library.persist = !crate::incognito::on();
    library.keep_bookmarks = true;
    library.refresh_bookmarks();
    library.expire(now());
    Mutex::new(library)
});

/// History and bookmarks, loaded on first use, with bookmarks read again if
/// the other brwsr saved them since (an ordinary and an incognito brwsr run
/// side by side, and either may add or remove one): so the star and the
/// bookmarks page show them. Looked for at most every
/// `LOOK_AT_BOOKMARKS_EVERY`, and before every change to them, so a change
/// here starts from them rather than saving them away.
pub fn lock() -> MutexGuard<'static, Library> {
    let mut library = LIBRARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if library.bookmarks_looked.is_none_or(|looked| looked.elapsed() >= LOOK_AT_BOOKMARKS_EVERY) {
        library.refresh_bookmarks();
    }
    library
}

/// Set while history has changes not yet saved (see `save_history`).
static HISTORY_CHANGED: AtomicBool = AtomicBool::new(false);
/// Held while history is saved, so `save_history_now` waits for a save
/// under way.
static SAVING_HISTORY: Mutex<()> = Mutex::new(());
/// Wakes the thread that saves history.
static HISTORY_SAVER: OnceLock<Mutex<mpsc::Sender<()>>> = OnceLock::new();

/// Saves history's changes now, if it has any, as brwsr quits.
pub fn save_history_now() {
    let _saving = SAVING_HISTORY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !HISTORY_CHANGED.swap(false, Ordering::SeqCst) {
        return;
    }
    // Snapshot with the lock held (a clone), put into words and
    // written without it: serializing 10,000 pages took ~1.8 ms under
    // the lock (measured 2026-12-13), and GPUI's thread waits on it.
    let history = LIBRARY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).history().into_iter().cloned().collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&history);
    match bytes {
        Ok(bytes) => write_bytes(HISTORY_FILE, &bytes),
        Err(error) => eprintln!("brwsr: can't save {HISTORY_FILE}: {error}"),
    }
}

/// The thread that saves history, `SAVE_HISTORY_AFTER` after a change and
/// the changes that follow within it.
fn save_history_later(changes: mpsc::Receiver<()>) {
    while changes.recv().is_ok() {
        let until = Instant::now() + SAVE_HISTORY_AFTER;
        loop {
            match changes.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(()) => continue,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return save_history_now(),
            }
        }
        save_history_now();
    }
}

fn file_time(name: &str) -> Option<SystemTime> {
    fs::metadata(path(name)).and_then(|file| file.modified()).ok()
}

impl Library {
    /// The history's generation: bumped on every change to it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// An empty library, for `LIBRARY` and tests to fill.
    fn blank() -> Self {
        Self {
            nodes: Vec::new(),
            index: HashMap::new(),
            free: Vec::new(),
            head: None,
            tail: None,
            live: 0,
            bookmarks: Vec::new(),
            persist: false,
            generation: 0,
            bookmarks_generation: 0,
            keep_bookmarks: true,
            bookmarks_time: None,
            bookmarks_looked: None,
        }
    }

    /// Links `entries` in, least recently visited first, as saved.
    /// A page saved twice (a file edited by hand, or merged) keeps its
    /// later, more recent entry: linking its slot in again without
    /// unlinking it would loop the list on itself.
    fn load_history(&mut self, entries: Vec<Visited>) {
        for entry in entries {
            let slot = self.slot_for(entry.url.clone());
            if self.nodes[slot].entry.replace(entry).is_some() {
                self.unlink(slot);
            } else {
                self.live += 1;
            }
            self.link_tail(slot);
        }
    }

    /// History's pages, least recently visited first.
    pub fn history(&self) -> Vec<&Visited> {
        let mut entries = Vec::with_capacity(self.live);
        let mut slot = self.head;
        while let Some(at) = slot {
            let node = &self.nodes[at];
            if let Some(entry) = &node.entry {
                entries.push(entry);
            }
            slot = node.next;
        }
        entries
    }

    /// A slot for a page: its own if it has one, else a free or new one.
    fn slot_for(&mut self, url: String) -> usize {
        if let Some(slot) = self.index.get(&url).copied() {
            return slot;
        }
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                self.nodes.push(Node { entry: None, prev: None, next: None });
                self.nodes.len() - 1
            }
        };
        self.index.insert(url, slot);
        slot
    }

    /// Links `slot` in at the tail (most recently visited).
    fn link_tail(&mut self, slot: usize) {
        self.nodes[slot].prev = self.tail;
        self.nodes[slot].next = None;
        match self.tail {
            Some(tail) => self.nodes[tail].next = Some(slot),
            None => self.head = Some(slot),
        }
        self.tail = Some(slot);
    }

    /// Unlinks `slot` from the list; its page stays in the slot.
    fn unlink(&mut self, slot: usize) {
        let (prev, next) = (self.nodes[slot].prev, self.nodes[slot].next);
        match prev {
            Some(prev) => self.nodes[prev].next = next,
            None => self.head = next,
        }
        match next {
            Some(next) => self.nodes[next].prev = prev,
            None => self.tail = prev,
        }
        self.nodes[slot].prev = None;
        self.nodes[slot].next = None;
    }

    /// Forgets `slot`'s page: unlinks it and frees the slot.
    fn forget(&mut self, slot: usize) {
        self.unlink(slot);
        if let Some(entry) = self.nodes[slot].entry.take() {
            self.index.remove(&entry.url);
            self.live -= 1;
        }
        self.free.push(slot);
    }

    /// Records a visit to `url`, `typed` if it came from the address field.
    pub fn visit(&mut self, url: &str, title: &str, typed: bool) {
        let now = now();
        let slot = self.slot_for(url.to_string());
        let is_new = self.nodes[slot].entry.is_none();
        {
            let entry = self.nodes[slot].entry.get_or_insert_with(|| Visited {
                url: url.to_string(),
                title: title.to_string(),
                first: now,
                last: now,
                visits: 0,
                typed: 0,
                recent: Vec::new(),
            });
            entry.last = now;
            entry.visits += 1;
            if !title.is_empty() {
                entry.title = title.to_string();
            }
            entry.typed += typed as u32;
            entry.recent.push(now);
            let extra = entry.recent.len().saturating_sub(RECENT_VISITS);
            entry.recent.drain(..extra);
        }
        if is_new {
            self.live += 1;
        } else {
            self.unlink(slot);
        }
        self.link_tail(slot);
        while self.live > HISTORY_LIMIT
            && let Some(head) = self.head
        {
            self.forget(head);
        }
        self.generation += 1;
        self.save_history();
        self.expire(now);
    }

    /// Drops the pages last visited more than `HISTORY_DAYS` before `now`:
    /// as brwsr starts, and as pages are visited, which finds them at the
    /// front, the least recently visited first.
    fn expire(&mut self, now: u64) {
        let mut expired = false;
        while let Some(head) = self.head
            && self.nodes[head].entry.as_ref().is_some_and(|entry| entry.last + KEEP_FOR < now)
        {
            self.forget(head);
            expired = true;
        }
        if expired {
            self.generation += 1;
            self.save_history();
            self.prune_favicons();
        }
    }

    /// The title of `url`, a page visited, came in or changed.
    pub fn retitle(&mut self, url: &str, title: &str) {
        if let Some(slot) = self.index.get(url).copied()
            && let Some(entry) = self.nodes[slot].entry.as_mut()
            && !title.is_empty()
            && entry.title != title
        {
            entry.title = title.to_string();
            self.generation += 1;
            self.save_history();
        }
    }

    pub fn visited(&self, url: &str) -> Option<&Visited> {
        self.index.get(url).and_then(|slot| self.nodes[*slot].entry.as_ref())
    }

    /// The bookmarks' generation: bumped on every change to them.
    pub fn bookmarks_generation(&self) -> u64 {
        self.bookmarks_generation
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|bookmark| bookmark.url == url)
    }

    /// Bookmarks `url`, or removes its bookmark.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) {
        self.refresh_bookmarks();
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
        self.bookmarks_generation += 1;
        self.save_bookmarks();
    }

    pub fn remove_history(&mut self, urls: &[String]) {
        let mut removed = false;
        for url in urls {
            if let Some(slot) = self.index.get(url).copied() {
                self.forget(slot);
                removed = true;
            }
        }
        if removed {
            self.generation += 1;
        }
        self.save_history();
        self.prune_favicons();
    }

    pub fn remove_bookmarks(&mut self, urls: &[String]) {
        self.refresh_bookmarks();
        let before = self.bookmarks.len();
        self.bookmarks.retain(|bookmark| !urls.contains(&bookmark.url));
        if self.bookmarks.len() != before {
            self.bookmarks_generation += 1;
        }
        self.save_bookmarks();
        self.prune_favicons();
    }

    /// The hosts of history's pages and the bookmarks.
    pub fn hosts(&self) -> HashSet<String> {
        let urls = self.history().into_iter().map(|entry| &entry.url);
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

    /// Has history saved, soon after (see `save_history_later`), off the
    /// thread that changed it.
    fn save_history(&self) {
        if !self.persist {
            return;
        }
        HISTORY_CHANGED.store(true, Ordering::SeqCst);
        let saver = HISTORY_SAVER.get_or_init(|| {
            let (sender, changes) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("brwsr-history".into())
                .spawn(move || save_history_later(changes));
            if let Err(error) = spawned {
                eprintln!("brwsr: history is saved as brwsr quits: {error}");
            }
            Mutex::new(sender)
        });
        let _ = saver.lock().map(|saver| saver.send(()));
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
        self.bookmarks_looked = Some(Instant::now());
        let time = file_time(BOOKMARKS_FILE);
        if time != self.bookmarks_time {
            self.bookmarks_time = time;
            self.bookmarks = read(BOOKMARKS_FILE);
            self.bookmarks_generation += 1;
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
    match serde_json::to_vec(value) {
        Ok(bytes) => write_bytes(name, &bytes),
        Err(error) => eprintln!("brwsr: can't save {name}: {error}"),
    }
}

fn write_bytes(name: &str, bytes: &[u8]) {
    let path = path(name);
    let saving = path.with_extension("saving");
    let result = fs::write(&saving, bytes).and_then(|()| fs::rename(&saving, &path));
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
        Self { keep_bookmarks: false, ..Self::blank() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_a_page_saved_twice_once() {
        let page = |url: &str, last: u64| Visited {
            url: url.to_string(),
            title: String::new(),
            first: last,
            last,
            visits: 1,
            typed: 0,
            recent: vec![last],
        };
        let mut library = Library::in_memory();
        // Twice in a row, which linked the slot to itself, and apart.
        library.load_history(vec![page("https://a.example/", 1), page("https://a.example/", 2), page("https://b.example/", 3), page("https://a.example/", 4)]);
        let pages: Vec<_> = library.history().iter().map(|entry| (entry.url.as_str(), entry.last)).collect();
        assert_eq!(pages, [("https://b.example/", 3), ("https://a.example/", 4)]);
        assert_eq!(library.live, 2);
    }

    #[test]
    fn counts_visits_once_per_page() {
        let mut library = Library::in_memory();
        library.visit("https://a.example/", "A", true);
        library.visit("https://b.example/", "", false);
        library.visit("https://c.example/", "C", false);
        // Titles can come in after other pages' visits.
        library.retitle("https://b.example/", "B");
        library.visit("https://a.example/", "A again", false);
        let urls: Vec<_> = library.history().iter().map(|entry| entry.url.as_str()).collect();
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
        let first = library.head.unwrap();
        library.nodes[first].entry.as_mut().unwrap().last -= KEEP_FOR + 1;
        library.expire(now());
        let urls: Vec<_> = library.history().iter().map(|entry| entry.url.as_str()).collect();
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
