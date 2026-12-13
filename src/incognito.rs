//! Incognito: brwsr started with `--incognito`, which Ctrl+Shift+N does
//! (see `browser.rs`) and Omarchy's private window key passes
//! (`omarchy-launch-browser --private`). A process of its own, with a window
//! of its own, as brwsr's pages are embedded in one window per process (see
//! embed.rs).
//!
//! Chromium's profile is kept in memory (an empty `cache_path`), its root in
//! `$XDG_RUNTIME_DIR`, which is in memory too and the user's alone, and the
//! root is deleted as it quits, or at the next incognito start after a crash.
//! A later incognito launch hands its URLs to the running one, as an ordinary
//! launch does to an ordinary brwsr, so incognito windows share one session:
//! those of one profile, as each profile has a root of its own.
//!
//! Nothing it browses is saved: no history, session, favicons, downloads
//! list or performance log, and Proton Pass isn't loaded, as Chrome runs no
//! extension in incognito unless asked. It reads what an ordinary brwsr saved:
//! history and bookmarks for suggestions, the ad block lists, and the
//! settings as they were when it started. It has no settings button or page;
//! the site's ad block button works, until it quits.
//!
//! Bookmarks are the exception: one added or removed here is saved, as
//! Chrome does, and both processes read `bookmarks.json` again before they
//! change it (see `library::lock`).

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The command line switch.
pub const SWITCH: &str = "--incognito";

static ON: OnceLock<bool> = OnceLock::new();

/// Whether this brwsr is incognito: started with `--incognito`.
pub fn on() -> bool {
    *ON.get_or_init(|| std::env::args().skip(1).any(|arg| arg == SWITCH))
}

/// Where Chromium keeps what it must write even for a profile in memory
/// (its root: the process lock, `Local State`, components). Each profile has
/// its own, so a dev build's or a test's incognito brwsr, on a profile of its
/// own (`XDG_DATA_HOME`), doesn't hand its URLs to the user's: the usual
/// profile's is `brwsr-incognito`, another's is named after its path.
pub fn root() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(std::env::temp_dir);
    runtime.join(root_name(&crate::cef_app::data_dir(), &usual_data_dir()))
}

/// The usual profile's path: `~/.local/share/brwsr`.
fn usual_data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".local/share").join(crate::APP_ID))
        .unwrap_or_default()
}

/// The root's name for the profile at `data`: `brwsr-incognito` for the
/// usual one, else with the path's FNV-1a hash, which is the same in every
/// build (std's hasher may change with Rust).
fn root_name(data: &Path, usual: &Path) -> String {
    let base = format!("{}-incognito", crate::APP_ID);
    if data == usual {
        return base;
    }
    let hash = data
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{base}-{:08x}", hash as u32)
}

/// Held for as long as this incognito brwsr runs, once it has the root
/// (see `prepare`).
static HELD: OnceLock<std::fs::File> = OnceLock::new();

/// Readies the root before CEF starts: what a crashed incognito brwsr left
/// is deleted, unless one is running, which this launch then hands its URLs
/// to. Widevine, which Chromium downloads into the root, is linked from the
/// ordinary profile, so DRM-protected media plays from the start.
///
/// One running is one holding a lock beside the root: Chromium's own lock
/// in it comes only partway through CEF's start, so a second launch right
/// after a first (Ctrl+Shift+N twice) found none and deleted the root the
/// first was starting in. The kernel lets go of it when a brwsr dies.
pub fn prepare() {
    let root = root();
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.with_extension("lock"));
    let alone = match lock {
        Ok(file) => file.try_lock().is_ok() && HELD.set(file).is_ok(),
        // Without one, as before: Chromium's lock.
        Err(_) => !running(&root),
    };
    if alone {
        let _ = std::fs::remove_dir_all(&root);
    }
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
    }
    let widevine = crate::cef_app::data_dir().join("WidevineCdm");
    let link = root.join("WidevineCdm");
    if widevine.is_dir() && link.symlink_metadata().is_err() {
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&widevine, &link);
    }
}

/// Deletes the root, as incognito brwsr quits, after CEF shut down.
pub fn clear() {
    let _ = std::fs::remove_dir_all(root());
}

/// Whether a brwsr runs on `root`: Chromium's lock there names the host and
/// the process (`<host>-<pid>`), and that process is alive.
fn running(root: &Path) -> bool {
    let Ok(target) = std::fs::read_link(root.join("SingletonLock")) else {
        return false;
    };
    target
        .to_string_lossy()
        .rsplit_once('-')
        .and_then(|(_, pid)| pid.parse::<u32>().ok())
        .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

/// Opens an incognito window: starts `brwsr --incognito`, which opens one,
/// or, while one runs, hands it a new tab.
pub fn open_window() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command
        .arg(SWITCH)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Its own process group, so it outlives this brwsr and a terminal's
    // signals to it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    match command.spawn() {
        // Reaped in the background, so it leaves no zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => eprintln!("brwsr: can't open an incognito window: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_per_profile() {
        let usual = Path::new("/home/a/.local/share/brwsr");
        assert_eq!(root_name(usual, usual), "brwsr-incognito");
        let dev = root_name(Path::new("/tmp/dev/brwsr"), usual);
        assert!(dev.starts_with("brwsr-incognito-") && dev.len() == "brwsr-incognito-".len() + 8);
        assert_eq!(dev, root_name(Path::new("/tmp/dev/brwsr"), usual));
        assert_ne!(dev, root_name(Path::new("/tmp/test/brwsr"), usual));
    }
}
