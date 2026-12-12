# brwsr against Chrome

The full results behind the [README](../README.md)'s table.

## After 0.16.3: no frame rate cap

brwsr 0.16.3 drew a page at 30 fps while its frames changed 2% of it or less; the build after it draws at the display's rate, as Chrome does (see [how-it-works.md](how-it-works.md)). Measured on 2026-12-12 with `bench/suite.py`: one round, three for Speedometer, on the same machine as below. Chrome had updated itself to 159.0.8154.58, a version ahead of brwsr's Chromium 158, so this compares across one Chromium version. Differences of a few percent are noise.

| Metric | What it measures | brwsr | Chrome 159 |
|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.28 s | 0.36 s |
| Startup: page loaded | Launch to a local page's load event | 0.29 s | 0.34 s |
| Startup: memory | With that one page open | 182 MB | 217 MB |
| Startup: graphics memory | VRAM and GTT | 406 MB | 245 MB |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.2 ms | 6.2 ms |
| Scroll: CPU | While scrolling | 17% | 16% |
| Scroll: GPU busy | The whole GPU | 32% | 31% |
| Scroll: power | While scrolling | 14.2 W | 14.7 W |
| WebGL: frame rate | A GPU-bound WebGL animation, frames per second | 161 | 160 |
| WebGL: CPU | While animating | 19% | 17% |
| WebGL: power | While animating | 22.8 W | 23.2 W |
| 4K video: frames | VP9 2160p at 60 fps: frames shown per second, dropped | 60, 0 | 60, 0 |
| 4K video: CPU | While playing | 14% | 13% |
| 4K video: power | While playing | 11.7 W | 11.9 W |
| Audio: CPU | Music playing in a background tab | 3.5% | 4.4% |
| Audio: power (1) | Music playing in a background tab | 6.7 W | 14.1 W |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.7 s | 0.8 s |
| 40 tabs: CPU after | Once loaded, at rest | 3.2% | 9.2% |
| 40 tabs: power after | Once loaded, at rest | 10.5 W | 11.3 W |
| 40 tabs: memory | Once loaded | 1065 MB | 1120 MB |
| 20 sites: load time (2) | Opening 20 popular sites at once, until all loaded | 5.5 s | 6.8 s |
| 20 sites: memory (2) | Once loaded | 2498 MB | 2837 MB |
| Speedometer 3.1 (3) | JavaScript and DOM work: score, three runs | 25.1, 25.6, 25.9 | 31.3, 31.7, 32.1 |
| MotionMark 1.3.1 | Graphics under load, shortened to 8 s a test: score | 1615 ± 9% | 1722 ± 12% |

1. Chrome's power with audio was 7.5 W the day before; something else in Chrome was busy this round.
2. brwsr blocks ads on them; Chrome ran without an ad blocker. The CPU and power once loaded swing widely between rounds in every browser, and aren't listed.
3. The same in brwsr 0.16.3, with the 30 fps mode, without it, and without ad blocking: 25.5 in three rounds each.

The 30 fps mode, measured with 0.16.3 that morning: MotionMark scored 423 with it and 1520 without it. It saved 2.3 W on an idle page whose only motion was a small pulsing dot (6.8 W against 9.1 W, and 6% of brwsr's CPU against 12%). Chrome has no such cap, so it was removed.

## 0.15: pages drawn into the window

brwsr 0.15 has Chromium draw each page straight into the window (see [how-it-works.md](how-it-works.md)), where 0.14 and earlier drew pages off screen and showed the frames. Measured on 2026-12-11 with `bench/suite.py`: one round, on the same machine as below, with Google Chrome 158.0.8127.107. The 0.15 column is the embedding build just before the release, which differs from 0.15.0 only in code for the old path that it no longer ran, and in a diagnostic log line in CEF; the 0.14 column is the installed 0.14.0. One round is noisier than the medians below: differences of a few percent are noise.

| Metric | What it measures | brwsr 0.15 | brwsr 0.14 | Chrome |
|---|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.28 s | 0.23 s | 0.28 s |
| Startup: page loaded | Launch to a local page's load event | 0.30 s | 0.25 s | 0.26 s |
| Startup: memory | With that one page open | 182 MB | 180 MB | 213 MB |
| Startup: graphics memory | VRAM and GTT | 469 MB | 363 MB | 245 MB |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 | 165 |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.2 ms | 6.9 ms | 6.2 ms |
| Scroll: CPU | While scrolling | 17% | 22% | 17% |
| Scroll: GPU busy | The whole GPU | 32% | 53% | 31% |
| Scroll: power | While scrolling | 14.2 W | 18.9 W | 14.3 W |
| Scroll: graphics memory | While scrolling | 421 MB | 478 MB | 234 MB |
| WebGL: frame rate | A GPU-bound WebGL animation, frames per second | 165 | 165 | 160 |
| WebGL: CPU | While animating | 20% | 26% | 17% |
| WebGL: GPU busy | While animating | 68% | 76% | 66% |
| WebGL: power | While animating | 25.3 W | 39.5 W | 23.6 W |
| 4K video: frames | VP9 2160p at 60 fps: frames shown per second, dropped | 60, 0 | 60, 0 | 60, 0 |
| 4K video: CPU | While playing | 15% | 16% | 13% |
| 4K video: GPU busy | While playing | 12% | 23% | 13% |
| 4K video: power | While playing | 11.7 W | 13.2 W | 12.3 W |
| Audio: CPU | Music playing in a background tab | 3.2% | 3.2% | 4.5% |
| Audio: power | Music playing in a background tab | 6.8 W | 7.1 W | 7.5 W |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.7 s | 0.6 s | 0.8 s |
| 40 tabs: CPU after | Once loaded, at rest | 3.0% | 3.9% | 9.3% |
| 40 tabs: power after | Once loaded, at rest | 10.6 W | 10.9 W | 11.6 W |
| 40 tabs: memory | Once loaded | 1068 MB | 1072 MB | 1117 MB |
| 40 tabs: graphics memory | Once loaded | 554 MB | 662 MB | 336 MB |
| 20 sites: memory (1) | Opening 20 popular sites at once, once loaded | 2744 MB | 2923 MB | 2821 MB |
| 20 sites: load time (2) | Until all loaded | 5.3 s | 5.1 s | 6.0 s |

1. brwsr blocks ads on them; Chrome ran without an ad blocker.
2. In the round above, one site took 16 s in 0.15 (12.1 s for all 20); a second round of 0.15 against a 0.15 build drawing off screen gave 5.3 s and 5.1 s, which is in this row. Chrome's is from the round above. The CPU and power once loaded swung widely between rounds in every browser, and aren't listed.

Not measured again: the latencies from Wayland traces. Embedded, Chromium commits its own frames, as Chrome does.

## 0.4.0: pages drawn off screen

brwsr 0.4.0 (CEF 158.0.8127.89) against Google Chrome 158.0.8127.107, the same Chromium version, so Blink and V8 are the same in both: the differences are what each does around them. Measured on a Ryzen 7 8745HS with Radeon 780M graphics, a 4K display at 165 Hz, Hyprland. Each browser ran alone, its window filling an empty workspace, pages at 150% zoom. Unless noted, figures are medians of 3 rounds of `bench/suite.py` (see [AGENTS.md](../AGENTS.md)). CPU is the browser's processes, where 100% is one core. Power is the chip's package power (CPU, GPU and memory). Memory is all the browser's processes; graphics memory, the VRAM and GTT it added. Lower is better, except for frame rates and scores.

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

## Not yet measured: FedCM off and real popups

Added 2026-12-10, after 0.13.0. brwsr crashed (SIGSEGV on CEF's UI thread) about a second after opening claude.ai's login page while signed in to Google: Google's script signs a returning account in through FedCM, and Chromium's FedCM dialog code (`IdentityDialogController::TrySetAccountView`) reads the Chrome browser window of the tab, which an off-screen browser doesn't have. Two changes followed:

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
