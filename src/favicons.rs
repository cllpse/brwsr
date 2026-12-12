//! Sites' favicons, kept in the profile (`favicons/<host>.png`), so the
//! smart search field's suggestions and the sites visited most show them
//! for sites not opened since brwsr started. A host's favicon goes when
//! history and bookmarks no longer have the host (see [`Favicons::prune`]):
//! removing a site from history takes its favicon too.

use gpui_kit::RenderImage;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
};

#[derive(Default)]
pub struct Favicons {
    /// By host: seen on tabs, or read from the profile.
    images: HashMap<String, Arc<RenderImage>>,
    /// Hosts looked for in the profile, and not there.
    missing: HashSet<String>,
}

static FAVICONS: LazyLock<Mutex<Favicons>> = LazyLock::new(Mutex::default);

/// The favicons. Where the library's lock is needed too, take it first.
pub fn lock() -> MutexGuard<'static, Favicons> {
    FAVICONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Favicons {
    /// A tab's favicon for `host`: kept, and saved unless it's the one
    /// saved already.
    pub fn seen(&mut self, host: &str, image: &Arc<RenderImage>) {
        let known = self.get(host);
        if known.as_ref().is_some_and(|known| Arc::ptr_eq(known, image)) {
            return;
        }
        if known.is_none_or(|known| known.as_bytes(0) != image.as_bytes(0)) {
            save(host, image);
        }
        // The tab's own from here on, so the next look is a pointer's.
        self.missing.remove(host);
        self.images.insert(host.to_string(), image.clone());
    }

    /// `host`'s favicon, from a tab or the profile.
    pub fn get(&mut self, host: &str) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.images.get(host) {
            return Some(image.clone());
        }
        if self.missing.contains(host) {
            return None;
        }
        let image = load(host);
        match &image {
            Some(image) => self.images.insert(host.to_string(), image.clone()),
            None => {
                self.missing.insert(host.to_string());
                None
            }
        };
        image
    }

    /// Forgets the favicons of hosts not in `keep`, and deletes their files.
    pub fn prune(&mut self, keep: &HashSet<String>) {
        self.images.retain(|host, _| keep.contains(host));
        let Ok(entries) = fs::read_dir(dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let host = name.to_str().and_then(|name| name.strip_suffix(".png"));
            if host.is_none_or(|host| !keep.contains(host)) {
                let _ = fs::remove_file(entry.path());
            }
        }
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
