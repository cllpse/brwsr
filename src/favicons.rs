//! Sites' favicons, kept in the profile (`favicons/<host>.png`), so the
//! smart search field's suggestions and the sites visited most show them
//! for sites not opened since brwsr started. A host's favicon goes when
//! history and bookmarks no longer have the host (see [`Favicons::prune`]):
//! removing a site from history takes its favicon too.
//!
//! Loads, saves and prunes run on a thread of their own: decoding a PNG
//! and writing it took GPUI's thread time in the middle of drawing, and
//! a load took the lock while it read from disk. A host asked for shows
//! its favicon once the load lands and the windows redraw.

use gpui_kit::RenderImage;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, mpsc},
};

#[derive(Default)]
pub struct Favicons {
    /// By host: seen on tabs, or read from the profile.
    images: HashMap<String, Arc<RenderImage>>,
    /// Hosts looked for in the profile, and not there.
    missing: HashSet<String>,
    /// Hosts whose load is under way on the worker thread.
    pending: HashSet<String>,
}

/// Work for the favicons thread: read, write, or delete files.
enum Job {
    Load(String),
    Save(String, Arc<RenderImage>),
    PruneFiles(HashSet<String>),
}

static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

/// Sends `job` to the favicons thread, starting it on first use.
fn enqueue(job: Job) {
    let sender = JOBS.get_or_init(|| {
        let (sender, jobs) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("brwsr-favicons".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    match job {
                        Job::Load(host) => {
                            let image = load(&host);
                            let mut favicons = lock();
                            // Pruned, or seen on a tab, meanwhile: the
                            // tab's own is already in.
                            if !favicons.pending.remove(&host) || favicons.images.contains_key(&host) {
                                continue;
                            }
                            match image {
                                Some(image) => {
                                    favicons.images.insert(host, image);
                                    drop(favicons);
                                    crate::toolbar::changed();
                                }
                                None => {
                                    favicons.missing.insert(host);
                                }
                            }
                        }
                        Job::Save(host, image) => {
                            // Still the tab's favicon in hand, and not
                            // the one saved already.
                            let current = lock().images.get(&host).is_some_and(|known| Arc::ptr_eq(known, &image));
                            let saved = load(&host).is_some_and(|known| known.as_bytes(0) == image.as_bytes(0));
                            if current && !saved {
                                save(&host, &image);
                            }
                        }
                        Job::PruneFiles(keep) => {
                            if let Ok(entries) = fs::read_dir(dir()) {
                                for entry in entries.flatten() {
                                    let name = entry.file_name();
                                    let host = name.to_str().and_then(|name| name.strip_suffix(".png"));
                                    if host.is_none_or(|host| !keep.contains(host)) {
                                        let _ = fs::remove_file(entry.path());
                                    }
                                }
                            }
                        }
                    }
                }
            });
        if let Err(error) = spawned {
            eprintln!("brwsr: favicons are kept in memory only: {error}");
        }
        sender
    });
    let _ = sender.send(job);
}

static FAVICONS: LazyLock<Mutex<Favicons>> = LazyLock::new(Mutex::default);

/// The favicons. Where the library's lock is needed too, take it first.
pub fn lock() -> MutexGuard<'static, Favicons> {
    FAVICONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Favicons {
    /// A tab's favicon for `host`: kept in memory at once, and saved
    /// on the worker thread unless it's the one saved already.
    pub fn seen(&mut self, host: &str, image: &Arc<RenderImage>) {
        if self.images.get(host).is_some_and(|known| Arc::ptr_eq(known, image)) {
            return;
        }
        // The tab's own from here on, so the next look is a pointer's,
        // and a load under way for it lands nowhere.
        self.missing.remove(host);
        self.pending.remove(host);
        self.images.insert(host.to_string(), image.clone());
        enqueue(Job::Save(host.to_string(), image.clone()));
    }

    /// `host`'s favicon, from a tab or the profile. One not loaded yet
    /// is `None` this time: its load is under way, and the windows
    /// redraw when it lands.
    pub fn get(&mut self, host: &str) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.images.get(host) {
            return Some(image.clone());
        }
        if !self.missing.contains(host) && self.pending.insert(host.to_string()) {
            enqueue(Job::Load(host.to_string()));
        }
        None
    }

    /// Forgets the favicons of hosts not in `keep`; their files are
    /// deleted on the worker thread.
    pub fn prune(&mut self, keep: &HashSet<String>) {
        self.images.retain(|host, _| keep.contains(host));
        self.missing.retain(|host| keep.contains(host));
        self.pending.retain(|host| keep.contains(host));
        enqueue(Job::PruneFiles(keep.clone()));
    }
}

/// `host`'s favicon as saved, a PNG, for brwsr's new tab page.
pub fn png(host: &str) -> Option<Vec<u8>> {
    fs::read(path(host)?).ok()
}

fn dir() -> PathBuf {
    crate::cef_app::data_dir().join("favicons")
}

/// Where `host`'s favicon is saved, if its name is safe as a file's.
fn path(host: &str) -> Option<PathBuf> {
    let safe = !host.is_empty()
        && !host.starts_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c));
    safe.then(|| dir().join(format!("{host}.png")))
}

/// GPUI's images are BGRA, PNG's RGBA: the same swap goes either way.
fn swap_red_blue(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn save(host: &str, image: &RenderImage) {
    // Incognito keeps no favicons of the sites it visits.
    if crate::incognito::on() {
        return;
    }
    let Some(path) = path(host) else {
        return;
    };
    let size = image.size(0);
    let Some(mut rgba) = image.as_bytes(0).map(<[u8]>::to_vec) else {
        return;
    };
    swap_red_blue(&mut rgba);
    let Some(buffer) = image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, rgba)
    else {
        return;
    };
    let saving = path.with_extension("saving");
    let result = fs::create_dir_all(dir())
        .map_err(|error| error.to_string())
        .and_then(|()| {
            buffer
                .save_with_format(&saving, image::ImageFormat::Png)
                .map_err(|error| error.to_string())
        })
        .and_then(|()| fs::rename(&saving, &path).map_err(|error| error.to_string()));
    if let Err(error) = result {
        eprintln!("brwsr: can't save {}: {error}", path.display());
    }
}

fn load(host: &str) -> Option<Arc<RenderImage>> {
    let bytes = fs::read(path(host)?).ok()?;
    let mut buffer = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    swap_red_blue(&mut buffer);
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}
