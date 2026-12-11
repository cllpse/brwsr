# brwsr

A web browser for [Omarchy](https://omarchy.org), in Rust. GPUI and GPUI Kit draw the window and toolbar; Chromium (CEF 158, off-screen rendering) draws the pages. It runs natively on Wayland. The toolbar follows Safari's Compact tab layout: the tabs share one row with the buttons, and the active tab is the address field.

## Install

It needs Omarchy on an x86-64 machine. Download `brwsr-<version>-x86_64.tar.zst` from the [releases](https://github.com/cllpse/brwsr/releases), then:

```sh
tar -xf brwsr-0.14.0-x86_64.tar.zst
brwsr-0.14.0-x86_64/install.sh
```

It installs for your user, without root: the browser in `~/.local/lib/brwsr`, `brwsr` in `~/.local/bin`, and an entry in the app launcher. A newer release installs over it the same way; `install.sh --uninstall` removes it. Your profile (`~/.local/share/brwsr`) stays either way.

Known limits:

- No private windows. Omarchy's private-window key (Super+Shift+Alt+B) opens an ordinary tab.

## Using it

- The toolbar: back, forward and reload; the tabs; new tab, downloads, bookmarks, history and settings. Its colors and font follow the Omarchy theme, and it animates with Hyprland's timings. Pages that offer a dark look use it under a dark theme, and switch along when the theme does.
- The active tab is the Smart Search field. Clicked into, it lists the sites you visit most; as you type, it completes sites you often visit inline, and suggests pages and past searches from history. Searches go to Google. A click anywhere outside the field leaves it.
- Hovering a tab shows its close button; right-clicking that button closes all other tabs, as does holding the right button on the tab for a second. Middle-click or right-click closes a tab, double-click duplicates it, and dragging reorders. Closing the tab in front brings the tab to its left to the front. A tab opened in the background shows an asterisk beside its icon until it's first brought to the front, and a tab playing sound shows a speaker; both are in the accent color until hovered.
- Tabs shrink to 120 px, still showing their favicon and the start of their title; more than fit scroll sideways with the mouse wheel or a touchpad, without a scrollbar.
- Ctrl+click, middle-click or right-click opens a link in a background tab after the current one; links from the same page line up in the order they were opened. Ctrl+Shift+click opens a link in front.
- Right-clicking a text field gives Undo, Redo, Cut, Copy, Paste and Select All, as far as the field allows; right-clicking selected text elsewhere gives Copy and a Google search for it. Text copied in a page pastes in other apps, and text copied in other apps pastes in pages.
- `brwsr://history` and `brwsr://bookmarks` list what you visited and saved, to open or delete.
- Downloads save to your download folder (`~/Downloads`) without asking, named apart from the files already there. `brwsr://downloads` lists them, to open, show in their folder, cancel or remove. The downloads button shows while that list has anything in it.
- `brwsr://settings` (the gear) puts the toolbar at the top or the bottom of the window, and hides any toolbar button, the tabs' close and bookmark buttons included. The settings button always shows. The toolbar spans the window above or below the page, or, displayed on top, floats over the page, which scrolls under it. At the top, pages make room for it: they start below it, and bars that stay at the top of pages move down below it. At the bottom, it rises above what stays at the bottom of the page under it, such as a cookie banner or a message field. On top, it shows one of these ways:
  - **Always shown** (the default).
  - **Hidden while reading**: it slides away as you scroll down or type in the page, and comes back as you scroll up, point at the window's edge it hid behind, press Ctrl+L or switch tabs.
  - **Small until used**: just the site's name, until pointed at or Ctrl+L; then it widens into the full toolbar.
- To make it the default browser, run `xdg-settings set default-web-browser brwsr.desktop`. That is what `omarchy default browser` does for the browsers it lists, and Omarchy's launchers follow it. Links from other apps then open in brwsr. While it runs, a link opens as a tab in front in its window, and the window comes forward; launching it again without a link opens a new tab there. Omarchy's web apps keep opening in Chrome or Chromium.
- Ads and trackers are blocked. Proton Pass is installed, for autofill: sign in from its icon in a login field (there's no toolbar button).
- Pages are zoomed to 150%, as in Chrome with its default zoom at 150%.

| Keys | Does |
|---|---|
| Ctrl+T, Ctrl+W | New tab, close tab |
| Ctrl+Shift+T | Reopen the tab closed last |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+Shift+Page Up, Page Down | Move the tab left, right |
| Ctrl+L | Edit the address |
| Ctrl+R, F5 | Reload |
| Alt+Left, Alt+Right, or the mouse's back and forward buttons | Back, forward |
| Ctrl+D | Bookmark the page |
| Ctrl+0 | Zoom back to 150% |
| F11 | Fullscreen |
| Esc | Leave a page's fullscreen |

## How it works

- **Pages.** Each tab is a CEF browser rendering off screen (`src/webview.rs`, `src/client.rs`). CEF runs its own UI thread, and its handlers send their changes to GPUI's main thread through a queue, so neither waits on the other's work (`src/cef_app.rs`).
- **Frames.** Chromium renders into a small pool of GPU buffers (dmabufs). Each new one goes straight to the compositor, in a Wayland subsurface over the page area: a frame is an attach and a commit, with no copy and no GPUI redraw (`src/subsurface.rs`). While GPUI draws something over the page (a menu), or where subsurfaces aren't available, GPUI draws the same buffer itself, imported into Vulkan without a copy (`src/dmabuf.rs`, with a patched GPUI renderer in `patches/`).
- **Frame rate.** Chromium draws at the display's rate, or at 30 fps while its frames change 2% of the page or less, with no input and no sound (`src/frame_rate.rs`). Off screen, Chromium redraws the whole page for every frame: at 165 Hz, Wikipedia's pulsing dot kept the GPU 20% busy (3 W). The cost, accepted: small animations run at 30 fps until there's input, and MotionMark, which lowers its load as the frame rate drops, scores far lower (note 4 below).
- **Frame timing.** Chromium's frame timer runs on its own, so its frames would reach the compositor at an arbitrary point of each refresh. brwsr reads when the compositor shows each frame (`wp_presentation`) and re-phases the timer so frames arrive about 2 ms before a vblank (`src/vsync.rs`).
- **Tabs.** Background tabs are hidden, so Chromium stops drawing them, but keep their last frame, shown at once when switched to. They aren't drawn ahead of a click: Chromium draws only a page it tells is visible, and a page told so may start its video or take the user to have seen it. For the same reason a page is told it's hidden while the window is out of sight (once Hyprland suspends it, as on a workspace not shown), and has focus only while its tab does in the active window: Chromium would otherwise focus each page as it loads, a background tab's too. A page going fullscreen takes the window fullscreen (`src/browser.rs`).
- **Corners.** Hyprland rounds every surface of a window, the page's subsurface included. GPUI draws the page's own pixels in the slivers the rounding cuts away, read back from frames that change them (`src/corners.rs`).
- **Codecs.** The official CEF builds leave out H.264, AAC and HEVC, so most MP4 video on the web (Google Photos, Twitch) wouldn't play. brwsr ships CEF built from source with them, by [cllpse/brwsr-cef](https://github.com/cllpse/brwsr-cef) on GitHub's runners (`cef.sh`).
- **GPU process.** CEF's shared frames need Chromium's X11 platform. Its GPU process runs ANGLE on EGL there, as Chrome does on Wayland: on GLX, its default, it converted every decoded video frame (`src/cef_app.rs`).
- **Toolbar.** Tab widths depend only on how many tabs there are, so loading pages don't move them (`src/tab_widths.rs`). Past 120 px, tabs scroll instead of shrinking; a wheel notch moves them by a tab, and the active tab scrolls into view when it changes. Colors and font come from the Omarchy theme (`src/theme.rs`), and so does the light or dark preference pages see (`prefers-color-scheme`), set in each tab through the DevTools protocol, as Chromium doesn't read the desktop's with CEF on its own thread (`src/client.rs`). Animations use Hyprland's durations and curves (`src/motion.rs`, `src/fades.rs`). Where it is and which buttons show come from `settings.json` (`src/settings.rs`); a change redraws the windows at once. Floating over the page, at the bottom or the top, the toolbar is 48 px from the window's edge, centered and only as wide as its tabs need, up to 15% of the window's width in from each side. As the page's subsurface would hide it, GPUI's renderer copies the toolbar's part of each frame it draws, shadow included, into a subsurface of its own above the page's, so the page keeps its subsurface (`Overlay` in `src/subsurface.rs`). How it keeps out of the page's way is in `src/floating.rs`: at the bottom, a script in each page's main frame reports what stays put under it as the page scrolls (fixed, stuck to the bottom, or in a page that doesn't scroll, outside what does), and it rises above that; hidden while reading, it follows the wheel and keys brwsr forwards to the page. Its moves take Hyprland's timings too: hiding as a window closes, coming back as one opens, rising and turning small or full as one resizes, the site and the full toolbar crossfading one after the other so the toolbar's pills never stick out past its ends. Floating at the top, pages make room for it (`src/top.rs`): a script in each page's main frame pads the document's top through a style sheet of its own, then moves down what padding doesn't move, found under the toolbar as the page changes or scrolls: fixed headers, sticky ones and what's placed against the document's top. Apps that fill the window are fitted to what's left of it rather than pushed past its bottom. Both scripts look only once the page is idle after drawing, so their reads don't force a layout or get in the way of the page's own work, and they don't watch inline styles, which pages that animate in script rewrite every frame.
- **Smart Search.** Suggestions rank as in Chromium's omnibox: by where the typed words match, and by how often and how recently a page was visited (`src/suggest.rs`). Before anything is typed, the sites visited most show, each once, ranked by all its pages' visits together. Sites' favicons are kept in the profile's `favicons` folder, so suggestions show them for sites not open, each only while history or bookmarks have the site (`src/favicons.rs`).
- **Lists and settings.** History, bookmarks, downloads and settings are JSON files in `~/.local/share/brwsr` (`src/library.rs`). The `brwsr://` pages show them, served from CEF's IO thread, and change them by posting to their own addresses, which other pages can't (`src/pages.rs`).
- **Downloads.** CEF's download handler names each file and saves it without a dialog (`src/downloads.rs`). A tab opened only for a download leaves the tab strip at once, but its browser stays open, out of sight, until the download ends: CEF stops reporting on a download once its browser closes. Chromium asks before a page's next download when there was no input since its last; with nowhere to ask, brwsr allows it, as Firefox does.
- **Clipboard.** Chromium's clipboard is X11's, on XWayland, and Hyprland shares the desktop's clipboard with X11 clients only while an XWayland window has the keyboard, which brwsr's never does. So brwsr carries text across itself (`src/clipboard.rs`): what a page copies goes to the desktop's clipboard, and before a page pastes, brwsr hands Chromium the desktop's text, with the page's HTML when it's the page's own copy. Images and files don't cross.
- **Sound.** CEF doesn't say which tabs are audible, so a script in each frame watches its media and Web Audio, and reports through the console (`src/audio.rs`).
- **Video and the display.** Chromium's wake lock for a playing video reaches only the desktop's D-Bus screensaver off screen, which keeps the display awake but names no window. So a script in each frame applies Blink's rule for that lock (a video that plays, and is audible or else over 75% in view and over a fifth of the viewport), and the window holds an idle inhibitor on its surface while its tab in front has such a video, as Chrome's window does (`src/video.rs`, `KeepAwake` in `src/subsurface.rs`). The compositor then knows which window keeps the display awake: Hyprland shows it as `inhibitingIdle`, for window rules to read.
- **Ad blocking.** Brave's [adblock-rust](https://github.com/brave/adblock-rust) with uBlock Origin's default lists: uBlock filters, EasyList, EasyPrivacy and Peter Lowe's. Requests are checked as Chromium makes them, and hiding rules are applied as pages load. The lists download to `~/.cache/brwsr/adblock` and refresh when they expire. Not yet: scriptlets, `$redirect`, procedural filters, or turning blocking off for a site (`src/adblock.rs`).
- **Extensions.** Proton Pass comes from the Chrome Web Store: unpacked with its key, so it keeps its ID, and loaded from the next start, as Chromium loads extensions only as it starts. Updates are checked daily. Tabs it opens become brwsr's tabs (`src/extensions.rs`).

## Performance vs. Chrome

brwsr 0.4.0 (CEF 158.0.8127.89) against Google Chrome 158.0.8127.107, the same Chromium version, so Blink and V8 are the same in both: the differences are what each does around them. Measured on a Ryzen 7 8745HS with Radeon 780M graphics, a 4K display at 165 Hz, Hyprland. Each browser ran alone, its window filling an empty workspace, pages at 150% zoom. Unless noted, figures are medians of 3 rounds of `bench/suite.py` (see AGENTS.md). CPU is the browser's processes, where 100% is one core. Power is the chip's package power (CPU, GPU and memory). Memory is all the browser's processes; graphics memory, the VRAM and GTT it added. Lower is better, except for frame rates and scores.

| Metric | What it measures | brwsr | Chrome |
|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.23 s | 0.36 s |
| Startup: page loaded | Launch to a local page's load event | 0.26 s | 0.33 s |
| Startup: memory | With that one page open | 179 MB | 229 MB |
| Startup: processes | Processes running | 9 | 14 |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.9 ms | 6.2 ms |
| Scroll: CPU | While scrolling | 28% | 17% |
| Scroll: compositor CPU | Hyprland, compositing the window | 7% | 6% |
| Scroll: GPU busy | The whole GPU | 67% | 62% |
| Scroll: power | While scrolling | 28.4 W | 21.1 W |
| Scroll: memory | While scrolling | 226 MB | 269 MB |
| Scroll: graphics memory | While scrolling | 489 MB | 268 MB |
| Scroll: commit to screen (1) | A frame's commit to the compositor showing it | 8.4 to 8.9 ms | 12.1 ms |
| Wheel: input to screen (1) | A mouse wheel notch to the first frame that moved | 19 to 28 ms | 14 to 26 ms |
| Touchpad: input to screen (1) | A two-finger touchpad scroll to the first frame that moved | 18 to 27 ms | 16 to 25 ms |
| WebGL: frame rate (2) | A GPU-bound WebGL animation, frames per second | 165 | 83 |
| WebGL: CPU | While animating | 30% | 15% |
| WebGL: GPU busy | While animating | 83% | 67% |
| WebGL: power | While animating | 48.2 W | 23.4 W |
| 4K video: frames | VP9 2160p at 60 fps, decoded on the GPU: frames shown per second, dropped | 60, 0 | 60, 0 |
| 4K video: CPU | While playing | 16% | 14% |
| 4K video: GPU busy | While playing | 41% | 27% |
| 4K video: power | While playing | 18.9 W | 17.8 W |
| 4K video: memory | While playing | 245 MB | 293 MB |
| Audio: CPU | Music playing in a background tab | 3.1% | 4.4% |
| Audio: power | Music playing in a background tab | 10.3 W | 9.7 W |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.6 s | 0.9 s |
| 40 tabs: CPU to load | CPU time spent loading them | 3.8 s | 5.2 s |
| 40 tabs: CPU after | Once loaded, at rest | 2.9% | 9.8% |
| 40 tabs: power after | Once loaded, at rest | 13.1 W | 15.7 W |
| 40 tabs: memory | Once loaded | 1067 MB | 1159 MB |
| 40 tabs: graphics memory | Once loaded | 592 MB | 341 MB |
| 40 tabs: processes | Once loaded | 48 | 53 |
| 20 sites: load time (3) | Opening 20 popular sites at once, until all loaded | 5.6 s | 5.4 s |
| 20 sites: CPU to load | CPU time spent loading them | 41.2 s | 40.8 s |
| 20 sites: CPU after | Once loaded, the shown page at rest, the rest in the background | 49% | 31% |
| 20 sites: compositor CPU | Hyprland, once loaded | 1.5% | 4.7% |
| 20 sites: GPU busy | Once loaded | 6% | 2% |
| 20 sites: power | Once loaded | 17.4 W | 16.0 W |
| 20 sites: memory | Once loaded | 2571 MB | 2769 MB |
| 20 sites: graphics memory | Once loaded | 548 MB | 206 MB |
| 20 sites: processes | Once loaded | 34 | 43 |
| Tab switch (1) | Ctrl+Tab to the next tab's page on screen | 42 to 51 ms | 49 ms |
| New tab under load (1) | Longest pause in the new-tab animation while 20 sites load (median of runs) | 15 ms | 30 to 43 ms |
| Window resize (1) | The window's new size to the page shown at that size | 40 to 70 ms | 21 to 38 ms |
| Speedometer 3.1 | Web app responsiveness, shortened to 3 iterations: score | 23.3 +/- 6.3 | 29.9 +/- 7.6 |
| MotionMark 1.3.1 (4) | Graphics under load, shortened to 8 s a test: score | 295 (1260 without the 30 fps mode) | 1684 |

1. From Wayland traces of single runs (`WAYLAND_DEBUG`, commits against `wp_presentation` feedback), not the suite; ranges are over runs.
2. brwsr's page draws at the display's rate, but the GPU can't keep up: a quarter to half of its frames are replaced before they're shown (89 to 123 shown per second, against Chrome's 83). Hence its power.
3. brwsr blocks ads on them; Chrome ran without an ad blocker.
4. brwsr draws a page at 30 fps while its frames change 2% of it or less. MotionMark lowers its load when the frame rate drops, which shrinks the changes further, so its Multiply and Suits tests end at almost nothing. With that mode off, brwsr scores 1260. Speedometer scores the same either way.

## Working on it

See [AGENTS.md](AGENTS.md): building, the code map, threads, switches, measuring and releasing.

## License

MIT; see `LICENSE`. Releases include the notices of what they're built from: `CREDITS.html` for Chromium, and `THIRD-PARTY-NOTICES.txt` for CEF, the Rust crates and the toolbar's Material Symbols icons. The ad block lists are downloaded, not shipped, and have their own licenses (GPLv3 for uBlock Origin's, GPLv3 or CC BY-SA for EasyList's).

## To revisit: FedCM off and real popups (performance not measured)

Added 2026-12-10. brwsr crashed (SIGSEGV on CEF's UI thread) about a second after opening claude.ai's login page while signed in to Google: Google's script signs a returning account in through FedCM, and Chromium's FedCM dialog code (`IdentityDialogController::TrySetAccountView`) reads the Chrome browser window of the tab, which an off-screen browser doesn't have. Two changes followed:

- FedCM is off (`--disable-features=FedCm`, `src/cef_app.rs`). Google's script then signs in through its own iframe and pop-up window.
- Windows pages open (`window.open`, `target=_blank`) are CEF popups, shown as tabs (`on_before_popup` in `src/client.rs`). Before, they were cancelled and reopened as unrelated tabs, so `window.open` returned `null` and the window had no `window.opener`, which sign-in windows post their result back through. A page that closes itself (`window.close()`) now closes its tab too.

Both were checked to work (the crash is gone, Google sign-in on claude.ai completes, a cross-origin popup's message reaches its opener and its tab closes after), but neither was benchmarked. The best guess, from the code and the figures above:

- **Everyday browsing: no change.** Startup, scrolling, video, WebGL, audio and the 40-tab and 20-site scenarios run no new code, apart from a few field reads in `WebView::flush` for each batch of CEF's changes: well under 0.1% of a core, even with 40 tabs. The switch is read once, at startup. Confidence: high.
- **Popups: a little less memory, one thread shared.** A popup on the same site as the page that opened it now runs in that page's renderer process, as in Chrome, since the two can script each other: one renderer fewer while it's open, 20 to 75 MB going by the per-process memory above. But a busy same-site popup now shares its opener's main thread. Cross-site popups, like Google's sign-in, keep a process of their own. A popup's tab no longer waits on CEF's thread for its browser to be created, so if anything it opens sooner. Confidence: medium.
- **Pages showing Google One Tap while signed in to Google: a little more.** Without FedCM, Google's script shows its prompt in an iframe from accounts.google.com, in a renderer process of its own: perhaps 20 to 40 MB and a fraction of a second of loading, while it shows. There's nothing in brwsr to compare it with, as FedCM crashed there. Confidence: low.

To check:

1. This build against 0.13.0 with the suite: copy the 0.13.0 release's `app/` into `target/bundle-release` (the suite's `brwsr-dev`), install this build (its `brwsr`), and run `bench/suite.py --only brwsr,brwsr-dev --rounds 3`. Expected: every figure within run-to-run noise. The suite's profiles aren't signed in to Google and none of its scenarios open popups, so this checks only that nothing else changed.
2. One Tap: with brwsr and Chrome both signed in to Google, compare memory and processes on a site that shows One Tap. Chrome uses FedCM there, so the difference is roughly the iframe's cost.
3. Popups: a page opening a window on its own site should add a tab but no renderer process.
