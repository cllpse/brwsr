//! A simple browser: GPUI + GPUI Kit for the window and toolbar, Chromium
//! (CEF) for the pages, which it draws into the window itself (see
//! embed.rs). Runs natively on Wayland.
//!
//! Usage: `./run.sh [--start-fullscreen] [url or search]...` (see `USAGE`)
//!
//!   BRWSR_OFF_SCREEN=1      draw pages off screen, as before 0.15, and show
//!                             their frames (see webview.rs); CPU_FRAMES,
//!                             COPY_FRAMES and NO_SUBSURFACE apply to that
//!                             path only
//!   BRWSR_CPU_FRAMES=1      take frames through the CPU instead of as GPU
//!                             textures (slower; for comparison/debugging)
//!   BRWSR_NO_SANDBOX=1      turn Chromium's sandbox off
//!   BRWSR_NO_ADBLOCK=1      don't block ads and trackers (see adblock.rs)
//!   BRWSR_NO_EXTENSIONS=1   don't install or load extensions (see
//!                             extensions.rs)
//!   BRWSR_CEF_SWITCHES=".." extra Chromium switches
//!   BRWSR_COPY_FRAMES=1     copy each GPU frame instead of drawing
//!                             Chromium's buffer directly (see dmabuf.rs)
//!   BRWSR_NO_SUBSURFACE=1   draw pages through GPUI instead of handing
//!                             frames to the compositor (see subsurface.rs)
//!   BRWSR_PERF_LOG=1        write a performance log (see perf.rs)

mod adblock;
mod audio;
mod browser;
mod cef_app;
mod client;
mod clipboard;
mod corners;
mod dmabuf;
mod downloads;
mod embed;
mod extensions;
mod fades;
mod favicons;
mod floating;
mod frame_rate;
mod keys;
mod library;
mod menu;
mod motion;
mod pages;
mod perf;
mod settings;
mod subsurface;
mod suggest;
mod tab_widths;
mod theme;
mod toolbar;
mod top;
mod video;
mod vsync;
mod webview;

use gpui_kit::*;

/// The app's name: its binary, Wayland app id (which the `.desktop` file and
/// icon go by), and the folders it keeps data and caches in.
pub const APP_ID: &str = env!("CARGO_PKG_NAME");

/// What `brwsr --help` prints. Omarchy's launcher reads a browser's help to
/// tell which flag opens a private window, so it must not start a browser.
const USAGE: &str = "\
Usage: brwsr [--start-fullscreen] [url or search]...

Opens each URL or search in a tab. While brwsr is running, they open in its
window instead, which comes forward; without any, a new tab opens there.";

fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return;
    }
    let args = cef::args::Args::new();
    // CEF runs its helper processes (renderer, GPU, ...) from this binary.
    if let Some(code) = cef_app::execute_subprocess(&args) {
        std::process::exit(code);
    }
    // Embedded pages need GPUI's Wayland connection, which only its window
    // gives: CEF starts as the window opens, before its first tabs.
    let embed = embed::on();
    if !embed {
        start_cef(&args, None);
    }

    gpui_kit::application()
        .with_assets(toolbar::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            // Each caret blink redraws the whole window. Like GTK, stop
            // blinking (caret shown) after 10 s without typing.
            let theme = gpui_kit::component::Theme::global_mut(cx);
            theme.cursor_blink = gpui_kit::base::input::CursorBlink::default()
                .with_idle_timeout(std::time::Duration::from_secs(10));
            gpui_kit::component::Theme::sync_base(cx);
            theme::init(cx);
            clipboard::init(cx);
            browser::init(cx);
            client::start_inbox(webview::flush_all, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    // The performance log ends with the browsing: what
                    // follows is shutting down.
                    perf::finish();
                    embed::stop_pointer();
                    webview::close_all(cx);
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
            let fullscreen = std::env::args().any(|arg| arg == "--start-fullscreen");
            let (window, browser) = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(if fullscreen {
                        WindowBounds::Fullscreen(bounds)
                    } else {
                        WindowBounds::Windowed(bounds)
                    }),
                    app_id: Some(APP_ID.into()),
                    // Transparent where GPUI draws nothing: under the page
                    // while its subsurface shows it (see subsurface.rs).
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    if embed {
                        let surfaces = embed::surfaces_of(window).expect("embedding needs a Wayland window");
                        start_cef(&args, Some(surfaces));
                        embed::forward_pointer(window, cx);
                    }
                    cx.new(|cx| browser::BrowserWindow::new(window, cx))
                },
            )
            .expect("failed to open the browser window");
            // GPUI Kit paints the theme's background over the whole window,
            // the page's area included.
            window
                .update(cx, |_, window, cx| {
                    gpui_kit::base::Root::update(window, cx, |root, _, _| {
                        root.style().background = Some(transparent_black().into());
                    })
                })
                .expect("the browser window is open");
            // Later launches' URLs open here (see `cef_app::relaunches`).
            if let Some(mut relaunches) = cef_app::relaunches() {
                cx.spawn(async move |cx| {
                    use futures::StreamExt as _;
                    while let Some(arguments) = relaunches.next().await {
                        let _ = cx.update_window(window, |_, window, cx| {
                            browser.update(cx, |browser, cx| {
                                browser.open_launched(arguments, window, cx)
                            })
                        });
                    }
                })
                .detach();
            }
        });

    cef_app::shutdown();
}

/// Starts CEF, and what needs it.
fn start_cef(args: &cef::args::Args, surfaces: Option<embed::Surfaces>) {
    cef_app::initialize(args, surfaces);
    // After CEF's start, which ends a launch that hands its URLs to a
    // running brwsr.
    perf::init();
    adblock::start();
    extensions::start();
    // Favicons of sites gone from history and bookmarks, as of last time.
    std::thread::spawn(|| {
        let keep = library::lock().hosts();
        favicons::lock().prune(&keep);
    });
    corners::init();
}
