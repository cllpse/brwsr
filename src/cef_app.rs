//! Process-wide CEF setup: subprocess dispatch, initialization, CEF's own
//! thread, and shutdown.
//!
//! CEF runs its browser-process UI thread itself (`multi_threaded_message_
//! loop`), apart from GPUI's main thread: its work, often hundreds of
//! milliseconds a second while pages load, never holds up GPUI's frames, nor
//! GPUI's frames its work. Handlers run on CEF's thread and report to GPUI's
//! through an inbox (see `client.rs`). GPUI's thread calls CEF's browser,
//! host and frame methods directly, which CEF allows from any thread: they
//! post to its own. Browsers are created on CEF's thread (`on_ui_thread`).

use cef::*;
use futures::channel::mpsc;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, atomic::Ordering},
    time::{Duration, Instant},
};

/// Unpacked extensions to load (browser process only; see extensions.rs).
static EXTENSIONS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// A job for CEF's UI thread.
type Job = Box<dyn FnOnce() + Send>;

wrap_task! {
    struct JobTask {
        job: Arc<Mutex<Option<Job>>>,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().ok().and_then(|mut job| job.take());
            if let Some(job) = job {
                job();
            }
        }
    }
}

/// Runs `f` on CEF's UI thread, later; false if CEF can't (it's shutting
/// down).
pub fn post_to_ui_thread(f: impl FnOnce() + Send + 'static) -> bool {
    let mut task = JobTask::new(Arc::new(Mutex::new(Some(Box::new(f) as Job))));
    post_task(ThreadId::UI, Some(&mut task)) != 0
}

/// Runs `f` on CEF's UI thread and waits for its result; `None` if CEF
/// can't run it (it's shutting down). CEF's thread never waits for GPUI's,
/// so this can't deadlock.
pub fn on_ui_thread<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if currently_on(ThreadId::UI) != 0 {
        return Some(f());
    }
    let (result, receive) = std::sync::mpsc::sync_channel(1);
    if !post_to_ui_thread(move || {
        let _ = result.send(f());
    }) {
        return None;
    }
    // Dropped unrun, the job drops `result`, which ends the wait.
    receive.recv().ok()
}

/// The arguments (URLs or searches) of each launch of brwsr while this one
/// runs, which hand them here and exit: Chromium lets one process use a
/// profile, and passes later launches' command lines to it. For GPUI's
/// thread to open (see `relaunches`).
static RELAUNCHED: OnceLock<mpsc::UnboundedSender<Vec<String>>> = OnceLock::new();
static RELAUNCHES: Mutex<Option<mpsc::UnboundedReceiver<Vec<String>>>> = Mutex::new(None);

/// What later launches asked for, as they come; once, for GPUI's thread.
pub fn relaunches() -> Option<mpsc::UnboundedReceiver<Vec<String>>> {
    RELAUNCHES.lock().ok()?.take()
}

wrap_browser_process_handler! {
    struct ProcessHandler;

    impl BrowserProcessHandler {
        // On CEF's UI thread. Handled here, or Chromium would open a window
        // of its own.
        fn on_already_running_app_relaunch(
            &self,
            command_line: Option<&mut CommandLine>,
            _current_directory: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            let mut arguments = CefStringList::new();
            if let Some(command_line) = command_line {
                command_line.arguments(Some(&mut arguments));
            }
            if let Some(relaunched) = RELAUNCHED.get() {
                let _ = relaunched.unbounded_send(arguments.into_iter().collect());
            }
            1
        }
    }
}

wrap_app! {
    struct BrowserApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(ProcessHandler::new())
        }

        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else {
                return;
            };
            let switch = |name: &str, value: Option<&str>| match value {
                Some(value) => command_line
                    .append_switch_with_value(Some(&name.into()), Some(&value.into())),
                None => command_line.append_switch(Some(&name.into())),
            };
            switch("noerrdialogs", None);
            // Don't ask the desktop keyring for a password store.
            switch("password-store", Some("basic"));
            // Pages are Wayland windows of their own, on GPUI's connection
            // (see embed.rs), drawn at the page zoom by Chromium's device
            // scale factor, as Chrome is in the benchmarks.
            switch("ozone-platform", Some("wayland"));
            switch("force-device-scale-factor", Some(&crate::webview::page_zoom().to_string()));
            // Opaque frames in a format without alpha (brwsr-cef's patch).
            // Hyprland goes by the format, not the opaque region: in RGBA, it
            // blurred behind the page on every frame, and its GPU time
            // scrolling a page at 4K/165 Hz was 60% instead of about 20%.
            switch("brwsr-opaque-rgbx", None);
            // Extra switches for experiments: BRWSR_CEF_SWITCHES="a b=c".
            if let Ok(extra) = std::env::var("BRWSR_CEF_SWITCHES") {
                for item in extra.split_whitespace() {
                    match item.split_once('=') {
                        Some((name, value)) => switch(name, Some(value)),
                        None => switch(item, None),
                    }
                }
            }
            // ANGLE on EGL, as Chrome uses on Wayland. Off screen, on X11,
            // Chromium chose GLX, through which the GPU process can't use
            // VA-API's decoded video frames directly and converted each one
            // first (VA-API post-processing: 9% of the GPU's compute engine
            // for 4K at 60 fps).
            if command_line.has_switch(Some(&"use-angle".into())) == 0 {
                switch("use-angle", Some("gl-egl"));
            }
            // Started without a window and with remote debugging, Chrome
            // stays up after its last browser closes, for the DevTools client
            // to close it, and CEF's shutdown waits on that forever.
            let debugging = ["remote-debugging-port", "remote-debugging-pipe"]
                .iter()
                .any(|&name| command_line.has_switch(Some(&name.into())) != 0);
            if !debugging {
                switch("no-startup-window", None);
            }
            // Adds to a list switch, after anything given already: a second
            // copy of the switch would replace the first rather than add.
            let add_to_list = |name: &str, item: &str| {
                let key: CefString = name.into();
                let mut list = CefString::from(&command_line.switch_value(Some(&key))).to_string();
                if !list.split(',').any(|existing| existing == item) {
                    if !list.is_empty() {
                        list.push(',');
                    }
                    list.push_str(item);
                    switch(name, Some(&list));
                }
            };
            // Overlay scrollbars: thin, and shown only while scrolling (like
            // macOS), instead of a 15 px scrollbar always beside the page.
            // In its default mode ("device"), Chromium 158 uses them only
            // where the OS settings ask for them, and with CEF on its own
            // thread it finds they don't: "overlay" makes them overlay
            // regardless.
            add_to_list("enable-features", "OverlayScrollbar:mode/overlay");
            // No FedCM (navigator.credentials.get({identity})), the API
            // "Sign in with Google" uses where it finds it. Its dialogs are
            // Chrome views on a Chrome browser window, which a CEF browser
            // lacks: in Chromium 158, IdentityDialogController::
            // TrySetAccountView reads a null BrowserWindowInterface, and the
            // browser crashed each time claude.ai's login page started
            // signing a returning Google account in. Without the API, Google's
            // script uses its sign-in iframe and pop-up window instead.
            add_to_list("disable-features", "FedCm");
            // What the settings hold back from Google (see privacy.rs). Only
            // the browser process reads the settings: it passes features and
            // switches on to the others itself.
            if process_type.is_none_or(|kind| kind.to_string().is_empty()) {
                let settings = crate::settings::lock();
                // Wheel scrolling moves the page at once, by whole steps.
                if !settings.is_on(crate::settings::Toggle::SmoothScrolling) {
                    switch("disable-smooth-scrolling", None);
                }
                // Nothing plays before the page is clicked, muted videos
                // included; Chromium's own policy lets those, and sound on
                // sites played often.
                if settings.is_on(crate::settings::Toggle::BlockAutoplay) {
                    switch("autoplay-policy", Some("document-user-activation-required"));
                }
                // HTTPS-First's balanced mode, which Chromium 158 turns on by
                // itself, asks before an http:// site on a warning page that
                // CEF doesn't have: in its place the navigation was blocked,
                // and sites only on http:// didn't open at all (0.16.9 too,
                // 2026-12-12: info.cern.ch, http.badssl.com). Without it,
                // HTTPS-Upgrades tries https:// and quietly falls back, as
                // Chrome does with "Always use secure connections" off.
                add_to_list("disable-features", "HttpsFirstBalancedModeAutoEnable");
                add_to_list("disable-features", "HttpsFirstBalancedMode");
                if !settings.is_on(crate::settings::Toggle::HttpsUpgrade) {
                    add_to_list("disable-features", "HttpsUpgrades");
                }
                for (name, value) in crate::privacy::switches(&settings) {
                    match (name, value) {
                        ("disable-features", feature) => add_to_list(name, feature),
                        (name, "") => switch(name, None),
                        (name, value) => switch(name, Some(value)),
                    }
                }
            }
            // Installed extensions (see extensions.rs).
            for extension in EXTENSIONS.get().into_iter().flatten() {
                add_to_list("load-extension", &extension.to_string_lossy());
            }
        }

        // In every process: the renderer needs to know the scheme too.
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            if let Some(registrar) = registrar {
                crate::pages::register_scheme(registrar);
            }
        }
    }
}

/// Runs CEF's subprocess logic. Returns `Some(exit code)` when this process
/// is a CEF helper (renderer, GPU, ...) and must exit.
pub fn execute_subprocess(args: &args::Args) -> Option<i32> {
    let _ = api_hash(crate::embed::api_version(), 0);
    let mut app = BrowserApp::new();
    let code = execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    (code >= 0).then_some(code)
}

/// Initializes CEF in the browser process; its UI thread starts. Chromium
/// shares GPUI's Wayland connection (`surfaces`), to embed pages in its
/// window (see embed.rs).
pub fn initialize(args: &args::Args, surfaces: crate::embed::Surfaces) {
    let incognito = crate::incognito::on();
    let _ = EXTENSIONS.set(if incognito { Vec::new() } else { crate::extensions::installed() });

    // Cookies, history and caches persist here; incognito, in memory, with
    // what Chromium writes anyway in a root of its own (see incognito.rs).
    let root = if incognito { crate::incognito::root() } else { data_dir() };
    let profile = if incognito { String::new() } else { root.join("profile").to_string_lossy().into_owned() };
    let settings = Settings {
        // Chromium's sandbox needs a setuid helper or unprivileged user
        // namespaces. BRWSR_NO_SANDBOX=1 turns it off if neither works.
        no_sandbox: std::env::var_os("BRWSR_NO_SANDBOX").is_some() as _,
        multi_threaded_message_loop: 1,
        root_cache_path: root.to_string_lossy().as_ref().into(),
        cache_path: profile.as_str().into(),
        persist_session_cookies: (!incognito) as _,
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };
    let (relaunched, relaunches) = mpsc::unbounded();
    let _ = RELAUNCHED.set(relaunched);
    if let Ok(mut slot) = RELAUNCHES.lock() {
        *slot = Some(relaunches);
    }
    let mut app = BrowserApp::new();
    let ok = crate::embed::initialize(args, &settings, &mut app, surfaces);
    // brwsr is running already, on this profile: Chromium has handed it this
    // launch's arguments, and it opens them (see `ProcessHandler`).
    if ok != 1
        && get_exit_code() == sys::cef_resultcode_t::CEF_RESULT_CODE_NORMAL_EXIT_PROCESS_NOTIFIED as i32
    {
        std::process::exit(0);
    }
    assert_eq!(ok, 1, "CEF failed to initialize");
    crate::pages::register_handlers();
}

/// Waits (briefly) for closing browsers to finish, then shuts CEF down.
/// Call on GPUI's main thread, where CEF was initialized, once every
/// browser was asked to close, and before GPUI quits: Chromium uses GPUI's
/// Wayland connection until it's shut down (it hides closing pages' surfaces,
/// and its cursor factory makes a cursor as it goes), and after GPUI had
/// disconnected, it crashed on every quit (SIGSEGV in libwayland).
pub fn shutdown() {
    let deadline = Instant::now() + Duration::from_secs(2);
    while crate::client::OPEN_BROWSERS.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    // CEF's UI thread runs until nothing keeps the profile alive.
    on_ui_thread(crate::adblock::release_context);
    cef::shutdown();
}

/// `$XDG_DATA_HOME/brwsr`, or `~/.local/share/brwsr`.
pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join(crate::APP_ID)
}
