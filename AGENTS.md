# AGENTS.md

How to work on brwsr: building, where things are, measuring and releasing. `README.md` says what the browser does and, briefly, how; `docs/how-it-works.md` says how in full, and `docs/benchmarks.md` has the measurements against Chrome.

## Build, run, test

- `./run.sh [--start-fullscreen] [url or search]...` builds a release build and runs it from `target/bundle-release`, beside links to the CEF runtime. `PROFILE=debug ./run.sh` builds a debug build.
- One brwsr runs per profile, and one incognito brwsr (`--incognito`, Ctrl+Shift+N) beside it, a process of its own with its profile in memory and its root in `$XDG_RUNTIME_DIR/brwsr-incognito` (another profile's is `brwsr-incognito-<hash of its path>`, so a throwaway profile's incognito brwsr stays apart from the installed one's): a second launch on the same profile hands its URLs to the running one (`cef_app::ProcessHandler`) and exits. So `./run.sh` while the installed brwsr is running only opens a tab there; quit it first, or give the dev build a throwaway profile (below).
- `./run.sh` and `./package.sh` first run `./cef.sh`, which downloads CEF 158 (about 170 MB, 570 MB unpacked) into `.cef/` (`CEF_PATH` in `.cargo/config.toml`), outside `target/` so `cargo clean` keeps it. It's CEF built from source with the proprietary codecs (H.264, AAC, HEVC), which the official builds leave out, and with the Wayland embedding pages are drawn through (`src/embed.rs`): the `embedded` variant that [cllpse/brwsr-cef](https://github.com/cllpse/brwsr-cef)'s `wayland-embed` branch builds. `cef.sh` pins the release's tag and the archive's SHA-256. A plain `cargo build` without `.cef/` downloads the official CEF instead, which plays none of those codecs and can't embed a page, so browsers fail to open; `./cef.sh` replaces it.
- The tests link libcef.so and find it in `target/bundle-release`, where `./run.sh` puts it: `LD_LIBRARY_PATH=target/bundle-release cargo test --release`. They and `cargo clippy --release --all-targets` are clean; keep them so. The patched GPUI Linux platform's own tests run from its folder, as the workspace can't turn on GPUI's test support for it: `cd patches/gpui-pre-linux && cargo test --release --lib --no-default-features --features wayland,test-support --target-dir ../../target/gpui-linux-tests`. GitHub's *Build* workflow (`.github/workflows/build.yml`) builds, tests and runs clippy on every push, in an Arch Linux container; a newer push to the same branch cancels the run still going. One ad block test needs the network and is ignored by default (add `adblock -- --ignored --nocapture`).
- The profile is `~/.local/share/brwsr`: CEF's data, `history.json`, `bookmarks.json`, `downloads.json`, `settings.json` and `session.json` (the tabs open, saved as they change), and the sites' favicons in `favicons/`. For a throwaway one, set `XDG_DATA_HOME`; downloads go to `XDG_DOWNLOAD_DIR` in `$XDG_CONFIG_HOME/user-dirs.dirs` (link `fontconfig` into a throwaway `XDG_CONFIG_HOME` to keep the font).
- The tree isn't formatted with `cargo fmt` as a whole: match the style around a change, and use rustfmt on new files.
- A dev build can run out of sight on a special workspace, started by Hyprland with rules of its own (`hl.dsp.exec_cmd(cmd, { workspace = "special:<name> silent", no_initial_focus = true, no_focus = true })`, which match only that process, not the installed brwsr's window), and be driven through `--remote-debugging-port`. Such a window isn't drawn, and Chromium is told its pages are hidden: no `requestAnimationFrame`, `IntersectionObserver` or `ResizeObserver` callbacks, and a video in a tab that was never shown doesn't start. Test what needs those in a window on screen, or a page script alone in headless Chromium.
- Tested only on Omarchy (Hyprland), an AMD Radeon 780M (RADV) and a 4K 165 Hz display; other GPUs and compositors are untested.

## Code map

| Where | What |
|---|---|
| `src/main.rs` | Entry point: CEF's subprocesses, start-up, the GPUI app, shutdown. Lists the environment switches. |
| `src/cef_app.rs` | CEF settings and Chromium switches (ANGLE on EGL, overlay scrollbars, ...), CEF's own UI thread, `on_ui_thread` / `post_to_ui_thread`, shutdown. |
| `src/client.rs` | One browser's CEF handlers (file dialogs among them), the `State` GPUI keeps from what they report, the inbox (`start_inbox`), `create_browser`, the pages' light or dark preference (`set_color_scheme`). |
| `src/webview.rs` | A browser as a GPUI view: where its page is placed, focus, hidden tabs, frame rate, page fullscreen, and the pointer's input over the page that the window acts on. |
| `src/embed.rs` | Pages drawn by Chromium into subsurfaces of the window: CEF's Wayland embedding, bounds, popups, and the foreign-surface locator for GPUI's pointer (`init_pointer`). |
| `src/browser.rs` | The window: toolbar layout, tabs, the Smart Search field, actions and key bindings. |
| `src/subsurface.rs` | What GPUI draws over the page (the floating toolbar, menus, suggestions), in subsurfaces above it (`Overlay`); the window's idle inhibitor (`KeepAwake`). |
| `src/dmabuf.rs` | Exports the overlays' buffers from GPUI's Vulkan device as dmabufs, for the compositor. |
| `src/tab_widths.rs`, `src/motion.rs`, `src/fades.rs` | Tab widths and their animation, Hyprland's animation timings, hover fades. |
| `src/toolbar.rs`, `src/theme.rs`, `src/menu.rs` | Toolbar pieces and icons (`assets/icons`), colors and font from the Omarchy theme, the context menu. |
| `src/suggest.rs` | Smart Search suggestions and inline completion. |
| `src/engines.rs` | Search engines: the field's own (DuckDuckGo, Google, or one added in Settings), the built-in ones keywords reach, and which result pages count as searches. |
| `src/privacy.rs` | What's held back from Google and trackers: Chromium switches for its own calls to Google, no cookies on third-party ad requests, Global Privacy Control, and clean addresses (`clean_url`). |
| `src/dark.rs` | Forced dark mode: per site (`dark_pages_sites` in `settings.json`), by the toolbar's button or its key, only under a dark theme and while the Dark pages setting is on. |
| `src/keys.rs` | The keyboard shortcuts: their defaults, the keys the settings give them, and how a change is bound at once. |
| `src/incognito.rs` | Incognito: `--incognito`, its in-memory profile and root, and what it doesn't save. |
| `src/session.rs` | The tabs open, saved as they change, for Ctrl+Shift+T after a start and Continue where you left off. |
| `src/library.rs` | History and bookmarks; reading and saving the profile's JSON files. |
| `src/favicons.rs` | Sites' favicons by host, kept in the profile for suggestions, while history or bookmarks have the host. |
| `src/settings.rs` | Settings: the toolbar's position, whether it's displayed on top of the page and how it shows there, which of its buttons show, whether it turns small instead of rising, pages' zoom, whether Proton Pass is installed, the search engines, privacy, tooltips, sleeping tabs, the new tab page, dark pages, and the keys. `settings::live` and `settings::ad_block_skips` read without the lock, for CEF's IO thread. |
| `src/floating.rs` | The toolbar displayed on top of the page: the script that finds what it rises above at the bottom, hiding while reading, small until used, and its moves. |
| `src/top.rs` | The toolbar on top of the page at the top: the script that makes room for it at the top of pages. |
| `src/downloads.rs` | Downloads: the download folder, file names, the list, cancelling, opening files. |
| `src/pages.rs` | The `brwsr://` pages: history, bookmarks, downloads and settings, and the requests they post. |
| `src/adblock.rs` | Ad and tracker blocking: lists, the engine, request and cosmetic filtering. |
| `src/extensions.rs`, `src/extensions/tabs.js` | Proton Pass from the Chrome Web Store, and the shim that opens its tabs as ours. |
| `src/audio.rs` | Which tabs are audible, and which play a video that counts for the idle inhibitor: one script in each frame reports both (`audio::report`). |
| `src/video.rs` | The rule for a video that keeps the display awake (Blink's, applied by `audio.rs`'s script), for the window's idle inhibitor. |
| `src/perf.rs` | The performance log (`BRWSR_PERF_LOG`): frames drawn, input, GPUI's thread, and each kind of process's CPU, GPU and memory, sampled on a thread of its own. |
| `patches/gpui-pre` | GPUI's core, patched to start a drag at the desktop's drag distance (10 px, Qt's) rather than 2 px, so a click on a tab that moves a little stays a click. Its examples, tests and benches are left out. `patches/gpui-pre.diff` is the change. |
| `patches/gpui-pre-linux` | GPUI's Linux platform, patched to use data-control for the clipboard (so Chromium's `wl_data_device` is the window's only one), to read the shared Wayland connection on a `wayland-reader` thread that wakes GPUI only when its own queue has events (avoiding wakeups on Chromium's frames), and to handle GPUI's pointer over embedded pages and overlays with unpressed page motion capped at ~120 Hz, and to give GPUI the keyboard on embedded surfaces too: raw keys on pages (for shortcuts; Chromium gets its own from the compositor), and on the overlays the input method, the clipboard and the active window as well, while GPUI's input method stays off over pages, which have Chromium's. Window activation follows `xdg_toplevel.configure`, not the keyboard surface, so clicking into or closing a page doesn't hide the floating toolbar. The foreign-surface locator (`embed::init_pointer`) assumes one window per process, as brwsr has. `patches/gpui-pre-linux.diff` is the change, to reapply on a new version. |
| `patches/gpui-pre-wgpu` | GPUI's Linux renderer, patched to copy part of each frame out (for the overlays); also to draw external textures and report when something covers them, which only the off-screen path used. `patches/gpui-pre-wgpu.diff` is the change, to reapply on a new version. |
| `cef.sh` | CEF with the proprietary codecs and the Wayland embedding, from cllpse/brwsr-cef's releases, into `.cef/`. |
| `packaging/`, `package.sh` | The release: `.desktop` entry, `install.sh`, license notices. `packaging/aur` is the pacman package `brwsr-bin`, made from the release archive. |
| `bench/` | The benchmarks (see below). |

## Threads

- GPUI's main thread owns the window, the views and each browser's `State` (`client.rs`).
- CEF runs its own UI thread (`multi_threaded_message_loop`). Handlers run there and never touch `State`: they send closures to the inbox, which GPUI's thread applies in order before `webview::flush_all` lets the views react. Only whether the page may have focus, and whether a page has loaded in it, are shared directly (`Shared`), because CEF's handlers read the one and set the other.
- GPUI's thread calls CEF's browser, host and frame methods directly; CEF posts them to its thread. Creating a browser has to happen on CEF's thread (`cef_app::on_ui_thread`). GPUI's thread may wait on CEF's, never the reverse, so nothing deadlocks.
- Chromium shares GPUI's Wayland connection and commits its pages' frames itself, on its own threads. A `wayland-reader` thread in `patches/gpui-pre-linux` is the sole Wayland socket reader on GPUI's side and wakes GPUI only when GPUI's own `EventQueue` has events, so GPUI does not wake for Chromium's frames. The pointer's input over a page reaches Chromium from the compositor and GPUI's own `wl_pointer` on GPUI's thread, using `embed::init_pointer` to map embedded pages and overlays back to the window.
- The library, settings and downloads sit behind mutexes: the `brwsr://` pages read and change them on CEF's IO thread, the download handler on CEF's UI thread, and GPUI's thread reads them as it draws. A change the toolbar shows calls `toolbar::changed`, which redraws the windows (`refresh_windows` redraws cached views too). Take the settings lock before the downloads lock where both are needed, and the library's before the favicons' (`Library::prune_favicons`). What's read every frame or every request is cached against a generation that moves on each change: the settings' (`settings::generation`, bumped last as they're published; the toolbar's `SettingsSnapshot`, the ad blocker's page and cosmetic caches, the search engines), history's and the bookmarks' (`Library::generation`, `bookmarks_generation`; the suggestions' prepared history). Favicons are loaded, saved and pruned on a `brwsr-favicons` thread, and the theme read off GPUI's thread, which only applies it.

## Environment switches

| Variable | Effect |
|---|---|
| `BRWSR_NO_ADBLOCK=1` | No ad blocking, lists included, whatever Settings says. |
| `BRWSR_NO_EXTENSIONS=1` | Don't install or load Proton Pass, even where Settings has it on (it's off by default). |
| `BRWSR_NO_SANDBOX=1` | Chromium's sandbox off, where user namespaces aren't available. |
| `BRWSR_CEF_SWITCHES="a b=c"` | Extra Chromium switches; the benchmarks pass `--remote-debugging-port` this way. |
| `BRWSR_PERF_LOG=1` | Write a performance log to `~/.local/state/brwsr/perf/<time>.jsonl`; a value with a `/` names the file. |

## Measuring

- `bench/suite.py` compares brwsr with Google Chrome, scenario by scenario, in about 3 minutes: startup, scrolling, WebGL, 4K video, audio in a background tab, 40 tabs and 20 real sites. `speedometer` and `motionmark` run when named. `--rounds N` repeats; `--only brwsr,brwsr-dev,chrome` picks the browsers. `brwsr` is the installed copy, and `brwsr-dev` this tree's build (`target/bundle-release`, as `./run.sh` leaves it). Results go to `bench/out/suite-<time>.json`; `--report <file>` prints one again. The file's docstring defines each measurement. New figures go in `docs/benchmarks.md`, and the README's short table takes its rows from there.
- Run `bench/media.sh` once first, for the test videos and audio. `--warmup` fills the browsers' profiles (caches, ad block lists).
- `bench/probe.py` runs one browser on a page that idles, scrolls and idles again, and splits CPU, GPU time and memory by process.
- The suite runs each browser alone on Hyprland workspace 7 and switches the screen there. Power and GPU figures are the whole machine's, so close anything busy (a playing video skews them). Don't close browsers you didn't start.
- `BRWSR_PERF_LOG=1` logs everyday browsing: a sample a second while anything happens (every 10 s while idle), with frames drawn, input, GPUI's thread by part, each kind of process's CPU, GPU engines and memory, Hyprland's, and the machine's GPU busy share and power; and events for page loads, stalls of GPUI's thread (50 ms or more) and the first window drawn. It names sites by host only. Logging takes about 1 ms of CPU a second, on its own thread. `bench/perf.py [log...]` summarizes the newest log, or the ones named, by state (scrolling, other input, loading, playing sound, animating, idle), by the toolbar's place (`--toolbar` keeps one) and by site; its docstring defines each field. A hidden window's pages draw no frames, so frame figures need the window on screen. Chromium commits its frames itself, so when they reach the screen isn't logged: use `WAYLAND_DEBUG=1` (below).
- Renderer attribution: join the sample's `renderers[].child` with `renderer_document.child` in the same log. Samples list each renderer's PID and CPU share. Document events record the CEF browser ID, main-frame status, and tab and frame hosts. A renderer can host multiple tabs or outlive a navigation, so interpret these events as history, not exclusive ownership. A null child ID means the process command line did not expose it; spare renderers and workers may also have no document event.
- Frame timing: with `WAYLAND_DEBUG=1`, a browser logs each surface commit and each `wp_presentation_feedback` event with timestamps, which gives commit-to-screen and input-to-screen times for both brwsr and Chrome. `BRWSR_PROFILE` (`src/profile.rs`: where GPUI's thread spends its time) is in commit `b94f8ce`, to bring back for such work.

## Releasing

1. In `CHANGELOG.md`, turn *Unreleased* into the version and date, a short list of what changed for the user. Set `version` in `Cargo.toml`; `cargo build --release` updates `Cargo.lock`. Update the version in the README's install example.
2. `./package.sh` builds `dist/brwsr-<version>-x86_64.tar.zst` and its `.sha256`: the browser and the CEF runtime, stripped of debug symbols, built in `target/package` with this machine's paths left out, plus the `.desktop` entry, icon (`assets/brwsr.svg`), license notices and `install.sh`.
3. Check it installs: extract it and run `install.sh` (close brwsr first).
4. Commit "Release <version>", tag `v<version>`, push both, then `gh release create v<version> dist/brwsr-<version>-x86_64.tar.zst dist/brwsr-<version>-x86_64.tar.zst.sha256 --title "brwsr <version>"`, with notes as earlier releases': What's new (the changelog's list, at more length where it helps), Install or update, Known limits, and last a line linking to the version's changelog entry (`Every release in short: [CHANGELOG.md](https://github.com/cllpse/brwsr/blob/main/CHANGELOG.md#0164-12-december-2026).`, the anchor being the heading in lowercase without its punctuation, spaces as dashes).
5. Update `packaging/aur`: set `pkgver` (and `pkgrel=1`) and `sha256sums` to the archive's `.sha256` in `PKGBUILD`, run `makepkg --printsrcinfo > .SRCINFO` there, check it builds with `makepkg` (in a copy, outside the tree), and commit both.

## Upgrading CEF

This happens on its own. Every night, brwsr-cef's *Watch CEF for brwsr* workflow (on its `main`, as GitHub runs schedules only from the default branch) looks in CEF's build index for the newest stable CEF, of any major version, and when it's newer than `CEF_VERSION` on `wayland-embed`, writes it there and runs *Build CEF* on that branch. Every six hours, brwsr's *CEF update* workflow (`.github/workflows/cef-update.yml`, in an Arch Linux container) runs `packaging/cef-update.sh`: when brwsr-cef has a newer embedded release than `cef.sh`'s, and crates.io the `cef` crate for it, it does the steps below and those of Releasing but the install check, commits "Update CEF to <version>" and "Release <version>" on `main`, and publishes the release: a build that passes its tests and clippy is released with no one checking it, so keep the tests covering what matters. A step that fails fails its run, and GitHub emails whoever last changed the workflow's schedule: patches that no longer apply, a build or tests that break on a new major version, or a crate that hasn't come out a week after the build. Run *CEF update* by hand with `dry_run` (and `force`, to try it without a newer CEF) to build, test and package without committing; its package is kept as the run's artifact. By hand, the steps are:

1. On brwsr-cef's `wayland-embed` branch, check its patches (`patches/`) still apply to the new version, then run its *Build CEF* workflow there (its `cef_version` input, or the file `CEF_VERSION`). It chains 5-hour jobs: 158.0.6 took 7½ hours from nothing, and the objects it caches for 90 days make a point release faster. It publishes a release tagged with the version and the variant (`-embedded`).
2. In `cef.sh`, set `version` to the release's tag and `sha256` to its `.tar.bz2`'s (the `.sha256` beside it).
3. Update the `cef` crate in `Cargo.toml` to the same CEF version, and the README's mentions of it.

## Decisions

- Pages draw at the display's rate, as in Chrome: brwsr caps no frame rate that Chrome doesn't. A 30 fps mode for pages whose frames changed little held MotionMark at 423 against 1520 without it (Chrome: 1684), to save 2.3 W on an idle page with a small animation.
- Downloads save without a dialog, and a page may download several files without input between (Chromium would ask; the permission handler in `client.rs` allows it). brwsr has no prompts to ask with.
- The settings button can't be hidden: it's the way back to the settings. Incognito has none, as it has no settings: it reads the ordinary brwsr's as it starts and saves none (its site ad block button lasts until it quits), so only one process ever writes `settings.json`. Bookmarks are saved from both, so `library::lock` reads `bookmarks.json` again when another process changed it.
- Nothing held back for privacy may take anything away from a site. Blocking all third-party cookies, hiding cookie banners and blocking "Sign in with Google" were left out for that; cookies are stripped only from third-party ad and analytics requests (`privacy::strips_cookies`). Chromium's component updater, Safe Browsing and spell-check stay: the updater brings Widevine.
- HTTPS-First's balanced mode is off (`cef_app.rs`): it needs a warning page CEF doesn't have, and without one Chromium blocked the fallback to `http://`, so sites only on `http://` didn't open. Chromium features that show a Chrome interstitial or dialog need checking in brwsr.
- Settings that are Chromium switches take effect when brwsr starts again: Chromium's preferences can't be set from CEF here, and CEF reads no policies.
- DuckDuckGo is the default engine. Google and engines added in Settings can be chosen too. Other built-in engines are reached by keyword.

## Conventions

- Comments and docs say why, in plain sentences. Where a number drove a choice, say what was measured and on what.
- A change the user notices goes under *Unreleased* in `CHANGELOG.md`, in its commit.
- One commit per change, on `main`. The title is short and imperative; the body says what changed and why, with measurements. Commit messages don't name design references.
- The desktop's look is read, not copied: colors and font from the current Omarchy theme (`colors.toml`, `shell.toml`), rounding from Hyprland's settings, animation timings from the Hyprland config named in `src/motion.rs`.
