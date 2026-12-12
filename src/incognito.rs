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
//! launch does to an ordinary brwsr, so incognito windows share one session.
//!
//! Nothing it browses is saved: no history, session, favicons, downloads
//! list or performance log, and Proton Pass isn't loaded, as Chrome runs no
//! extension in incognito unless asked. It reads what an ordinary brwsr saved
//! (history and bookmarks for suggestions), and shares its settings, which
//! either process may change (`settings::watch`), and the ad block lists.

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
/// (its root: the process lock, `Local State`, components).
pub fn root() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("{}-incognito", crate::APP_ID))
}

/// Readies the root before CEF starts: what a crashed incognito brwsr left
/// is deleted, unless one is running, which this launch then hands its URLs
/// to. Widevine, which Chromium downloads into the root, is linked from the
/// ordinary profile, so DRM-protected media plays from the start.
pub fn prepare() {
    let root = root();
    if !running(&root) {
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
