//! Downloads: saved to the desktop's download folder, listed in
//! `<data>/downloads.json`, and shown at brwsr://downloads (see `pages.rs`).
//!
//! CEF reports each download on its UI thread (the download handler in
//! `client.rs`). brwsr names the file itself, so nothing asks where to save
//! it: the page's suggested name, in the download folder, with " (1)" and on
//! added where a file has that name already. The page's requests (open,
//! cancel, remove, clear) come on CEF's IO thread. The toolbar shows the
//! downloads button while the list has anything in it.

use cef::*;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex, MutexGuard},
};

const FILE: &str = "downloads.json";
/// How much of a download's address the list keeps.
const URL_KEPT: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Going,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Download {
    /// Ours, kept across starts (CEF's ids start over each time).
    pub id: u64,
    pub url: String,
    pub path: PathBuf,
    /// The file's size in bytes, when known, and the bytes received.
    pub total: Option<u64>,
    pub received: u64,
    pub status: Status,
    /// When it started and ended, in milliseconds since the Unix epoch.
    pub started: u64,
    #[serde(default)]
    pub ended: Option<u64>,
    /// CEF's id for it, while it goes on.
    #[serde(skip)]
    cef_id: Option<u32>,
    /// The browser it came from, by CEF's id: CEF reports on it only
    /// while that browser is open.
    #[serde(skip)]
    browser: Option<i32>,
    /// Whether the downloads page has shown it since it started. Until it
    /// has, the toolbar's downloads button is in the accent color. Those
    /// saved before this was kept count as seen.
    #[serde(default = "seen_before", skip_serializing_if = "Clone::clone")]
    seen: bool,
}

fn seen_before() -> bool {
    true
}

impl Download {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

pub struct Downloads {
    /// The oldest first.
    pub list: Vec<Download>,
    /// Whether changes are saved, and the toolbar told (not in tests).
    persist: bool,
}

static DOWNLOADS: LazyLock<Mutex<Downloads>> = LazyLock::new(|| {
    // Incognito lists only its own downloads, and saves no list.
    let mut list: Vec<Download> = if crate::incognito::on() { Vec::new() } else { crate::library::read(FILE) };
    // Those still going when brwsr last quit didn't finish.
    for download in &mut list {
        if download.status == Status::Going {
            download.status = Status::Failed;
        }
    }
    Mutex::new(Downloads {
        list,
        persist: !crate::incognito::on(),
    })
});

/// The downloads, loaded on first use.
pub fn lock() -> MutexGuard<'static, Downloads> {
    DOWNLOADS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

thread_local! {
    /// What cancels each download going on, by CEF's id: kept on CEF's UI
    /// thread, where CEF reports them.
    static CANCELS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::default();
}

impl Downloads {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Whether a download hasn't been on the downloads page yet.
    pub fn unseen(&self) -> bool {
        self.list.iter().any(|download| !download.seen)
    }

    /// The downloads page shows them all.
    pub fn mark_seen(&mut self) {
        if self.unseen() {
            self.list.iter_mut().for_each(|download| download.seen = true);
            self.changed();
        }
    }

    pub fn get(&self, id: u64) -> Option<&Download> {
        self.list.iter().find(|download| download.id == id)
    }

    /// Whether a download from the browser `browser` (CEF's id) goes on.
    pub fn going_in(&self, browser: i32) -> bool {
        self.list
            .iter()
            .any(|download| download.status == Status::Going && download.browser == Some(browser))
    }

    /// A download starts, CEF's `cef_id`, in the browser `browser`, from
    /// `url`, for which the page suggests the file name `name`. Returns
    /// where its file goes.
    pub fn start(&mut self, cef_id: u32, browser: Option<i32>, url: &str, name: &str) -> PathBuf {
        let path = unique(&download_dir(), &file_name(name), |path| {
            path.exists()
                || self.list.iter().any(|download| {
                    download.status == Status::Going && download.path == path
                })
        });
        let id = self.list.iter().map(|download| download.id).max().map_or(1, |id| id + 1);
        self.list.push(Download {
            id,
            // A data: address can run to megabytes.
            url: url.chars().take(URL_KEPT).collect(),
            path: path.clone(),
            total: None,
            received: 0,
            status: Status::Going,
            started: crate::library::now(),
            ended: None,
            cef_id: Some(cef_id),
            browser,
            seen: false,
        });
        self.changed();
        path
    }

    /// CEF reports on the download `cef_id`. `path` is where it ended up,
    /// once done.
    fn update(&mut self, cef_id: u32, received: u64, total: Option<u64>, status: Status, path: Option<PathBuf>) {
        let Some(download) = self.list.iter_mut().find(|download| download.cef_id == Some(cef_id)) else {
            return;
        };
        download.received = received;
        download.total = total.or(download.total);
        if status == Status::Going {
            return;
        }
        download.status = status;
        download.ended = Some(crate::library::now());
        download.cef_id = None;
        if let Some(path) = path {
            download.path = path;
        }
        self.changed();
    }

    /// Cancels these downloads, where they're still going.
    pub fn cancel(&self, ids: &[u64]) {
        for download in self.list.iter().filter(|download| ids.contains(&download.id)) {
            if let Some(cef_id) = download.cef_id {
                cancel(cef_id);
            }
        }
    }

    /// Takes these downloads off the list, cancelling those still going.
    /// Their files stay.
    pub fn remove(&mut self, ids: &[u64]) {
        self.cancel(ids);
        self.list.retain(|download| !ids.contains(&download.id));
        self.changed();
    }

    /// Takes everything off the list but the downloads still going.
    pub fn clear(&mut self) {
        self.list.retain(|download| download.status == Status::Going);
        self.changed();
    }

    fn changed(&self) {
        if self.persist {
            crate::library::write(FILE, &self.list);
            crate::toolbar::changed();
        }
    }
}

/// CEF reports progress on a download (on its UI thread).
pub fn updated(item: &DownloadItem, callback: Option<&DownloadItemCallback>) {
    let cef_id = item.id();
    let status = if item.is_complete() != 0 {
        Status::Done
    } else if item.is_canceled() != 0 {
        Status::Cancelled
    } else if item.is_interrupted() != 0 {
        Status::Failed
    } else {
        Status::Going
    };
    CANCELS.with_borrow_mut(|cancels| match (status, callback) {
        (Status::Going, Some(callback)) => {
            cancels.insert(cef_id, callback.clone());
        }
        (Status::Going, None) => {}
        _ => {
            cancels.remove(&cef_id);
        }
    });
    let path = (status == Status::Done)
        .then(|| CefString::from(&item.full_path()).to_string())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let total = u64::try_from(item.total_bytes()).ok().filter(|&total| total > 0);
    let received = u64::try_from(item.received_bytes()).unwrap_or(0);
    lock().update(cef_id, received, total, status, path);
}

/// Cancels CEF's download `cef_id`, on CEF's UI thread.
fn cancel(cef_id: u32) {
    crate::cef_app::post_to_ui_thread(move || {
        // Out of the map first: cancelling reports back at once.
        let callback = CANCELS.with_borrow(|cancels| cancels.get(&cef_id).cloned());
        if let Some(callback) = callback {
            callback.cancel();
        }
    });
}

/// Opens `path` with the desktop's app for it.
pub fn open(path: &Path) {
    xdg_open(path);
}

/// Shows `paths` in the desktop's file manager, selected in their folder:
/// the file manager's `org.freedesktop.FileManager1` service, which Omarchy's
/// (Folio) and GNOME's provide. Without one, their folders open with the
/// desktop's app for folders.
pub fn show(paths: &[PathBuf]) {
    let uris: Vec<String> = paths
        .iter()
        .filter_map(|path| url::Url::from_file_path(path).ok())
        .map(|url| format!("'{}'", url.as_str().replace('\'', "%27")))
        .collect();
    if uris.is_empty() {
        return;
    }
    let paths = paths.to_vec();
    // Off the caller's thread: the call waits for the file manager to start.
    let _ = std::thread::Builder::new().name("brwsr-show".into()).spawn(move || {
        let shown = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest=org.freedesktop.FileManager1",
                "--object-path=/org/freedesktop/FileManager1",
                "--method=org.freedesktop.FileManager1.ShowItems",
                &format!("[{}]", uris.join(", ")),
                "",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !shown.is_ok_and(|status| status.success()) {
            let mut folders: Vec<&Path> = paths.iter().filter_map(|path| path.parent()).collect();
            folders.dedup();
            folders.into_iter().for_each(xdg_open);
        }
    });
}

fn xdg_open(path: &Path) {
    let child = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        // Waited for, so it doesn't stay behind as a zombie.
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("brwsr-xdg-open".into())
                .spawn(move || child.wait());
        }
        Err(error) => eprintln!("brwsr: can't run xdg-open: {error}"),
    }
}

/// The desktop's download folder: `XDG_DOWNLOAD_DIR` in `user-dirs.dirs`,
/// else ~/Downloads. Made if it isn't there.
pub fn download_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let dir = std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|dirs| user_dir(&dirs, "XDG_DOWNLOAD_DIR", &home))
        .unwrap_or_else(|| home.join("Downloads"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `key`'s folder in a `user-dirs.dirs` file, where lines read
/// `KEY="$HOME/Downloads"` or give an absolute path.
fn user_dir(dirs: &str, key: &str, home: &Path) -> Option<PathBuf> {
    dirs.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?;
        let value = value.trim().trim_matches('"');
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(value),
        };
        // xdg-user-dirs turns a folder off by setting it to the home folder.
        (path.is_absolute() && path != home).then_some(path)
    })
}

/// A file name from a page's suggestion: its last part, without control
/// characters, or "download".
fn file_name(suggested: &str) -> String {
    let name: String = suggested
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        "download".to_string()
    } else {
        name.to_string()
    }
}

/// `name` in `dir`, or the first of "name (1).ext", "name (2).ext", ...
/// that isn't `taken`.
fn unique(dir: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let path = dir.join(name);
    if !taken(&path) {
        return path;
    }
    let (stem, extension) = split_extension(name);
    (1..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){extension}")))
        .find(|path| !taken(path))
        .unwrap_or_else(|| dir.join(format!("{stem} ({}){extension}", crate::library::now())))
}

/// `name`'s stem and extension, dot included: a two-part one for
/// compressed tarballs, none for a name starting with its only dot.
fn split_extension(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.').filter(|&dot| dot > 0) else {
        return (name, "");
    };
    let (stem, extension) = name.split_at(dot);
    match stem.strip_suffix(".tar") {
        Some(base) if !base.is_empty() => (base, &name[base.len()..]),
        _ => (stem, extension),
    }
}

#[cfg(test)]
impl Downloads {
    fn in_memory() -> Self {
        Self {
            list: Vec::new(),
            persist: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_files_apart() {
        let dir = Path::new("/d");
        let taken = ["/d/a.txt", "/d/a (1).txt", "/d/x.tar.gz", "/d/.bashrc"];
        let taken = |path: &Path| taken.iter().any(|t| Path::new(t) == path);
        assert_eq!(unique(dir, "b.txt", taken), Path::new("/d/b.txt"));
        assert_eq!(unique(dir, "a.txt", taken), Path::new("/d/a (2).txt"));
        assert_eq!(unique(dir, "x.tar.gz", taken), Path::new("/d/x (1).tar.gz"));
        assert_eq!(unique(dir, ".bashrc", taken), Path::new("/d/.bashrc (1)"));
        assert_eq!(file_name("../../etc/passwd"), "passwd");
        assert_eq!(file_name(" \u{7}"), "download");
        assert_eq!(file_name(".."), "download");
    }

    #[test]
    fn reads_the_download_folder() {
        let home = Path::new("/home/u");
        let dirs = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Hentet\"\n";
        assert_eq!(user_dir(dirs, "XDG_DOWNLOAD_DIR", home), Some(PathBuf::from("/home/u/Hentet")));
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"/srv/dl\"", "XDG_DOWNLOAD_DIR", home), Some(PathBuf::from("/srv/dl")));
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"$HOME/\"", "XDG_DOWNLOAD_DIR", home), None);
        assert_eq!(user_dir("", "XDG_DOWNLOAD_DIR", home), None);
    }

    #[test]
    fn keeps_a_list() {
        let mut downloads = Downloads::in_memory();
        let push = |downloads: &mut Downloads, id, status| {
            downloads.list.push(Download {
                id,
                url: "https://example.com/a.zip".into(),
                path: PathBuf::from(format!("/d/{id}.zip")),
                total: Some(10),
                received: 0,
                status,
                started: 0,
                ended: None,
                cef_id: (status == Status::Going).then_some(id as u32),
                browser: Some(7),
                seen: true,
            })
        };
        push(&mut downloads, 1, Status::Done);
        push(&mut downloads, 2, Status::Going);
        push(&mut downloads, 3, Status::Failed);
        assert!(downloads.going_in(7));
        downloads.update(2, 10, Some(10), Status::Done, None);
        assert!(!downloads.going_in(7));
        assert_eq!(downloads.get(2).map(|d| (d.status, d.received)), Some((Status::Done, 10)));
        downloads.remove(&[3]);
        assert_eq!(downloads.list.len(), 2);
        downloads.clear();
        assert!(downloads.is_empty());
    }

    #[test]
    fn is_unseen_until_the_page_shows_it() {
        let mut downloads = Downloads::in_memory();
        let dir = std::env::temp_dir().join(format!("brwsr-seen-{}", std::process::id()));
        // Saved before brwsr kept whether they were seen: seen.
        let saved: Vec<Download> = serde_json::from_str(
            r#"[{"id":1,"url":"u","path":"/d/a","total":null,"received":0,"status":"done","started":0}]"#,
        )
        .unwrap();
        downloads.list = saved;
        assert!(!downloads.unseen());
        let _ = std::fs::create_dir_all(&dir);
        downloads.list.push(Download { seen: false, path: dir.join("b"), id: 2, ..downloads.list[0].clone() });
        assert!(downloads.unseen());
        // Kept across starts while unseen, and left out once seen.
        let json = serde_json::to_string(&downloads.list).unwrap();
        assert!(json.contains(r#""seen":false"#), "{json}");
        downloads.mark_seen();
        assert!(!downloads.unseen());
        assert!(!serde_json::to_string(&downloads.list).unwrap().contains(r#""seen""#));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
