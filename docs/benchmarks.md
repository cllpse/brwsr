# brwsr against Chrome

The full results behind the [README](../README.md)'s table.

Each table's last column compares brwsr with Chrome, as the README's does: a green ↑ where brwsr does better, by how much of Chrome's figure, a red ↓ where it does worse, and a gray none where the two are within 5% of each other. Lower is better, except frame rates, frames shown and scores. Where a cell has two figures, each is compared; a range is compared by its middle, and Speedometer's three runs by their medians. In the 0.15 table, it compares brwsr 0.15 with Chrome.

## After 0.16.3: no frame rate cap

brwsr 0.16.3 drew a page at 30 fps while its frames changed 2% of it or less; the build after it draws at the display's rate, as Chrome does (see [how-it-works.md](how-it-works.md)). Measured on 2026-12-12 with `bench/suite.py`: one round, three for Speedometer, on the same machine as below. Chrome had updated itself to 159.0.8154.58, a version ahead of brwsr's Chromium 158, so this compares across one Chromium version. Differences of a few percent are noise.

| Metric | What it measures | brwsr | Chrome 159 | Difference |
|---|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.28 s | 0.36 s | $\color{green}{\uparrow\ \textsf{22\\%}}$ |
| Startup: page loaded | Launch to a local page's load event | 0.29 s | 0.34 s | $\color{green}{\uparrow\ \textsf{15\\%}}$ |
| Startup: memory | With that one page open | 182 MB | 217 MB | $\color{green}{\uparrow\ \textsf{16\\%}}$ |
| Startup: graphics memory | VRAM and GTT | 406 MB | 245 MB | $\color{red}{\downarrow\ \textsf{66\\%}}$ |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 | $\color{darkgray}{\textsf{none}}$ |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.2 ms | 6.2 ms | $\color{darkgray}{\textsf{none}}$ |
| Scroll: CPU | While scrolling | 17% | 16% | $\color{red}{\downarrow\ \textsf{6\\%}}$ |
| Scroll: GPU busy | The whole GPU | 32% | 31% | $\color{darkgray}{\textsf{none}}$ |
| Scroll: power | While scrolling | 14.2 W | 14.7 W | $\color{darkgray}{\textsf{none}}$ |
| WebGL: frame rate | A GPU-bound WebGL animation, frames per second | 161 | 160 | $\color{darkgray}{\textsf{none}}$ |
| WebGL: CPU | While animating | 19% | 17% | $\color{red}{\downarrow\ \textsf{12\\%}}$ |
| WebGL: power | While animating | 22.8 W | 23.2 W | $\color{darkgray}{\textsf{none}}$ |
| 4K video: frames | VP9 2160p at 60 fps: frames shown per second, dropped | 60, 0 | 60, 0 | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| 4K video: CPU | While playing | 14% | 13% | $\color{red}{\downarrow\ \textsf{8\\%}}$ |
| 4K video: power | While playing | 11.7 W | 11.9 W | $\color{darkgray}{\textsf{none}}$ |
| Audio: CPU | Music playing in a background tab | 3.5% | 4.4% | $\color{green}{\uparrow\ \textsf{20\\%}}$ |
| Audio: power<sup><b>1</b></sup> | Music playing in a background tab | 6.7 W | 14.1 W | $\color{green}{\uparrow\ \textsf{52\\%}}$ |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.7 s | 0.8 s | $\color{green}{\uparrow\ \textsf{13\\%}}$ |
| 40 tabs: CPU after | Once loaded, at rest | 3.2% | 9.2% | $\color{green}{\uparrow\ \textsf{65\\%}}$ |
| 40 tabs: power after | Once loaded, at rest | 10.5 W | 11.3 W | $\color{green}{\uparrow\ \textsf{7\\%}}$ |
| 40 tabs: memory | Once loaded | 1065 MB | 1120 MB | $\color{green}{\uparrow\ \textsf{5\\%}}$ |
| 20 sites: load time<sup><b>2</b></sup> | Opening 20 popular sites at once, until all loaded | 5.5 s | 6.8 s | $\color{green}{\uparrow\ \textsf{19\\%}}$ |
| 20 sites: memory<sup><b>2</b></sup> | Once loaded | 2498 MB | 2837 MB | $\color{green}{\uparrow\ \textsf{12\\%}}$ |
| Speedometer 3.1<sup><b>3</b></sup> | JavaScript and DOM work: score, three runs | 25.1, 25.6, 25.9 | 31.3, 31.7, 32.1 | $\color{red}{\downarrow\ \textsf{19\\%}}$ |
| MotionMark 1.3.1 | Graphics under load, shortened to 8 s a test: score | 1615 ± 9% | 1722 ± 12% | $\color{red}{\downarrow\ \textsf{6\\%}}$ |

<sub><sup><b>1</b></sup> Chrome's power with audio was 7.5 W the day before; something else in Chrome was busy this round.</sub>

<sub><sup><b>2</b></sup> brwsr blocks ads on them; Chrome ran without an ad blocker. The CPU and power once loaded swing widely between rounds in every browser, and aren't listed.</sub>

<sub><sup><b>3</b></sup> The same in brwsr 0.16.3, with the 30 fps mode, without it, and without ad blocking: 25.5 in three rounds each.</sub>

The 30 fps mode, measured with 0.16.3 that morning: MotionMark scored 423 with it and 1520 without it. It saved 2.3 W on an idle page whose only motion was a small pulsing dot (6.8 W against 9.1 W, and 6% of brwsr's CPU against 12%). Chrome has no such cap, so it was removed.

## 0.15: pages drawn into the window

brwsr 0.15 has Chromium draw each page straight into the window (see [how-it-works.md](how-it-works.md)), where 0.14 and earlier drew pages off screen and showed the frames. Measured on 2026-12-11 with `bench/suite.py`: one round, on the same machine as below, with Google Chrome 158.0.8127.107. The 0.15 column is the embedding build just before the release, which differs from 0.15.0 only in code for the old path that it no longer ran, and in a diagnostic log line in CEF; the 0.14 column is the installed 0.14.0. One round is noisier than the medians below: differences of a few percent are noise.

| Metric | What it measures | brwsr 0.15 | brwsr 0.14 | Chrome | Difference |
|---|---|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.28 s | 0.23 s | 0.28 s | $\color{darkgray}{\textsf{none}}$ |
| Startup: page loaded | Launch to a local page's load event | 0.30 s | 0.25 s | 0.26 s | $\color{red}{\downarrow\ \textsf{15\\%}}$ |
| Startup: memory | With that one page open | 182 MB | 180 MB | 213 MB | $\color{green}{\uparrow\ \textsf{15\\%}}$ |
| Startup: graphics memory | VRAM and GTT | 469 MB | 363 MB | 245 MB | $\color{red}{\downarrow\ \textsf{91\\%}}$ |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 | 165 | $\color{darkgray}{\textsf{none}}$ |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.2 ms | 6.9 ms | 6.2 ms | $\color{darkgray}{\textsf{none}}$ |
| Scroll: CPU | While scrolling | 17% | 22% | 17% | $\color{darkgray}{\textsf{none}}$ |
| Scroll: GPU busy | The whole GPU | 32% | 53% | 31% | $\color{darkgray}{\textsf{none}}$ |
| Scroll: power | While scrolling | 14.2 W | 18.9 W | 14.3 W | $\color{darkgray}{\textsf{none}}$ |
| Scroll: graphics memory | While scrolling | 421 MB | 478 MB | 234 MB | $\color{red}{\downarrow\ \textsf{80\\%}}$ |
| WebGL: frame rate | A GPU-bound WebGL animation, frames per second | 165 | 165 | 160 | $\color{darkgray}{\textsf{none}}$ |
| WebGL: CPU | While animating | 20% | 26% | 17% | $\color{red}{\downarrow\ \textsf{18\\%}}$ |
| WebGL: GPU busy | While animating | 68% | 76% | 66% | $\color{darkgray}{\textsf{none}}$ |
| WebGL: power | While animating | 25.3 W | 39.5 W | 23.6 W | $\color{red}{\downarrow\ \textsf{7\\%}}$ |
| 4K video: frames | VP9 2160p at 60 fps: frames shown per second, dropped | 60, 0 | 60, 0 | 60, 0 | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| 4K video: CPU | While playing | 15% | 16% | 13% | $\color{red}{\downarrow\ \textsf{15\\%}}$ |
| 4K video: GPU busy | While playing | 12% | 23% | 13% | $\color{green}{\uparrow\ \textsf{8\\%}}$ |
| 4K video: power | While playing | 11.7 W | 13.2 W | 12.3 W | $\color{green}{\uparrow\ \textsf{5\\%}}$ |
| Audio: CPU | Music playing in a background tab | 3.2% | 3.2% | 4.5% | $\color{green}{\uparrow\ \textsf{29\\%}}$ |
| Audio: power | Music playing in a background tab | 6.8 W | 7.1 W | 7.5 W | $\color{green}{\uparrow\ \textsf{9\\%}}$ |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.7 s | 0.6 s | 0.8 s | $\color{green}{\uparrow\ \textsf{13\\%}}$ |
| 40 tabs: CPU after | Once loaded, at rest | 3.0% | 3.9% | 9.3% | $\color{green}{\uparrow\ \textsf{68\\%}}$ |
| 40 tabs: power after | Once loaded, at rest | 10.6 W | 10.9 W | 11.6 W | $\color{green}{\uparrow\ \textsf{9\\%}}$ |
| 40 tabs: memory | Once loaded | 1068 MB | 1072 MB | 1117 MB | $\color{darkgray}{\textsf{none}}$ |
| 40 tabs: graphics memory | Once loaded | 554 MB | 662 MB | 336 MB | $\color{red}{\downarrow\ \textsf{65\\%}}$ |
| 20 sites: memory<sup><b>1</b></sup> | Opening 20 popular sites at once, once loaded | 2744 MB | 2923 MB | 2821 MB | $\color{darkgray}{\textsf{none}}$ |
| 20 sites: load time<sup><b>2</b></sup> | Until all loaded | 5.3 s | 5.1 s | 6.0 s | $\color{green}{\uparrow\ \textsf{12\\%}}$ |

<sub><sup><b>1</b></sup> brwsr blocks ads on them; Chrome ran without an ad blocker.</sub>

<sub><sup><b>2</b></sup> In the round above, one site took 16 s in 0.15 (12.1 s for all 20); a second round of 0.15 against a 0.15 build drawing off screen gave 5.3 s and 5.1 s, which is in this row. Chrome's is from the round above. The CPU and power once loaded swung widely between rounds in every browser, and aren't listed.</sub>

Not measured again: the latencies from Wayland traces. Embedded, Chromium commits its own frames, as Chrome does.

## 0.4.0: pages drawn off screen

brwsr 0.4.0 (CEF 158.0.8127.89) against Google Chrome 158.0.8127.107, the same Chromium version, so Blink and V8 are the same in both: the differences are what each does around them. Measured on a Ryzen 7 8745HS with Radeon 780M graphics, a 4K display at 165 Hz, Hyprland. Each browser ran alone, its window filling an empty workspace, pages at 150% zoom. Unless noted, figures are medians of 3 rounds of `bench/suite.py` (see [AGENTS.md](../AGENTS.md)). CPU is the browser's processes, where 100% is one core. Power is the chip's package power (CPU, GPU and memory). Memory is all the browser's processes; graphics memory, the VRAM and GTT it added. Lower is better, except for frame rates and scores.

| Metric | What it measures | brwsr | Chrome | Difference |
|---|---|---|---|---|
| Startup: window | Launch to the window on screen | 0.23 s | 0.36 s | $\color{green}{\uparrow\ \textsf{36\\%}}$ |
| Startup: page loaded | Launch to a local page's load event | 0.26 s | 0.33 s | $\color{green}{\uparrow\ \textsf{21\\%}}$ |
| Startup: memory | With that one page open | 179 MB | 229 MB | $\color{green}{\uparrow\ \textsf{22\\%}}$ |
| Startup: processes | Processes running | 9 | 14 | $\color{green}{\uparrow\ \textsf{36\\%}}$ |
| Scroll: frame rate | A long page scrolled by script, frames per second | 165 | 165 | $\color{darkgray}{\textsf{none}}$ |
| Scroll: frame time, 95th percentile | Time between the page's frames | 6.9 ms | 6.2 ms | $\color{red}{\downarrow\ \textsf{11\\%}}$ |
| Scroll: CPU | While scrolling | 28% | 17% | $\color{red}{\downarrow\ \textsf{65\\%}}$ |
| Scroll: compositor CPU | Hyprland, compositing the window | 7% | 6% | $\color{red}{\downarrow\ \textsf{17\\%}}$ |
| Scroll: GPU busy | The whole GPU | 67% | 62% | $\color{red}{\downarrow\ \textsf{8\\%}}$ |
| Scroll: power | While scrolling | 28.4 W | 21.1 W | $\color{red}{\downarrow\ \textsf{35\\%}}$ |
| Scroll: memory | While scrolling | 226 MB | 269 MB | $\color{green}{\uparrow\ \textsf{16\\%}}$ |
| Scroll: graphics memory | While scrolling | 489 MB | 268 MB | $\color{red}{\downarrow\ \textsf{82\\%}}$ |
| Scroll: commit to screen<sup><b>1</b></sup> | A frame's commit to the compositor showing it | 8.4 to 8.9 ms | 12.1 ms | $\color{green}{\uparrow\ \textsf{29\\%}}$ |
| Wheel: input to screen<sup><b>1</b></sup> | A mouse wheel notch to the first frame that moved | 19 to 28 ms | 14 to 26 ms | $\color{red}{\downarrow\ \textsf{18\\%}}$ |
| Touchpad: input to screen<sup><b>1</b></sup> | A two-finger touchpad scroll to the first frame that moved | 18 to 27 ms | 16 to 25 ms | $\color{red}{\downarrow\ \textsf{10\\%}}$ |
| WebGL: frame rate<sup><b>2</b></sup> | A GPU-bound WebGL animation, frames per second | 165 | 83 | $\color{green}{\uparrow\ \textsf{99\\%}}$ |
| WebGL: CPU | While animating | 30% | 15% | $\color{red}{\downarrow\ \textsf{100\\%}}$ |
| WebGL: GPU busy | While animating | 83% | 67% | $\color{red}{\downarrow\ \textsf{24\\%}}$ |
| WebGL: power | While animating | 48.2 W | 23.4 W | $\color{red}{\downarrow\ \textsf{106\\%}}$ |
| 4K video: frames | VP9 2160p at 60 fps, decoded on the GPU: frames shown per second, dropped | 60, 0 | 60, 0 | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| 4K video: CPU | While playing | 16% | 14% | $\color{red}{\downarrow\ \textsf{14\\%}}$ |
| 4K video: GPU busy | While playing | 41% | 27% | $\color{red}{\downarrow\ \textsf{52\\%}}$ |
| 4K video: power | While playing | 18.9 W | 17.8 W | $\color{red}{\downarrow\ \textsf{6\\%}}$ |
| 4K video: memory | While playing | 245 MB | 293 MB | $\color{green}{\uparrow\ \textsf{16\\%}}$ |
| Audio: CPU | Music playing in a background tab | 3.1% | 4.4% | $\color{green}{\uparrow\ \textsf{30\\%}}$ |
| Audio: power | Music playing in a background tab | 10.3 W | 9.7 W | $\color{red}{\downarrow\ \textsf{6\\%}}$ |
| 40 tabs: load time | Opening 40 local pages at once, until all loaded | 0.6 s | 0.9 s | $\color{green}{\uparrow\ \textsf{33\\%}}$ |
| 40 tabs: CPU to load | CPU time spent loading them | 3.8 s | 5.2 s | $\color{green}{\uparrow\ \textsf{27\\%}}$ |
| 40 tabs: CPU after | Once loaded, at rest | 2.9% | 9.8% | $\color{green}{\uparrow\ \textsf{70\\%}}$ |
| 40 tabs: power after | Once loaded, at rest | 13.1 W | 15.7 W | $\color{green}{\uparrow\ \textsf{17\\%}}$ |
| 40 tabs: memory | Once loaded | 1067 MB | 1159 MB | $\color{green}{\uparrow\ \textsf{8\\%}}$ |
| 40 tabs: graphics memory | Once loaded | 592 MB | 341 MB | $\color{red}{\downarrow\ \textsf{74\\%}}$ |
| 40 tabs: processes | Once loaded | 48 | 53 | $\color{green}{\uparrow\ \textsf{9\\%}}$ |
| 20 sites: load time<sup><b>3</b></sup> | Opening 20 popular sites at once, until all loaded | 5.6 s | 5.4 s | $\color{darkgray}{\textsf{none}}$ |
| 20 sites: CPU to load | CPU time spent loading them | 41.2 s | 40.8 s | $\color{darkgray}{\textsf{none}}$ |
| 20 sites: CPU after | Once loaded, the shown page at rest, the rest in the background | 49% | 31% | $\color{red}{\downarrow\ \textsf{58\\%}}$ |
| 20 sites: compositor CPU | Hyprland, once loaded | 1.5% | 4.7% | $\color{green}{\uparrow\ \textsf{68\\%}}$ |
| 20 sites: GPU busy | Once loaded | 6% | 2% | $\color{red}{\downarrow\ \textsf{200\\%}}$ |
| 20 sites: power | Once loaded | 17.4 W | 16.0 W | $\color{red}{\downarrow\ \textsf{9\\%}}$ |
| 20 sites: memory | Once loaded | 2571 MB | 2769 MB | $\color{green}{\uparrow\ \textsf{7\\%}}$ |
| 20 sites: graphics memory | Once loaded | 548 MB | 206 MB | $\color{red}{\downarrow\ \textsf{166\\%}}$ |
| 20 sites: processes | Once loaded | 34 | 43 | $\color{green}{\uparrow\ \textsf{21\\%}}$ |
| Tab switch<sup><b>1</b></sup> | Ctrl+Tab to the next tab's page on screen | 42 to 51 ms | 49 ms | $\color{green}{\uparrow\ \textsf{5\\%}}$ |
| New tab under load<sup><b>1</b></sup> | Longest pause in the new-tab animation while 20 sites load (median of runs) | 15 ms | 30 to 43 ms | $\color{green}{\uparrow\ \textsf{59\\%}}$ |
| Window resize<sup><b>1</b></sup> | The window's new size to the page shown at that size | 40 to 70 ms | 21 to 38 ms | $\color{red}{\downarrow\ \textsf{86\\%}}$ |
| Speedometer 3.1 | Web app responsiveness, shortened to 3 iterations: score | 23.3 +/- 6.3 | 29.9 +/- 7.6 | $\color{red}{\downarrow\ \textsf{22\\%}}$ |
| MotionMark 1.3.1<sup><b>4</b></sup> | Graphics under load, shortened to 8 s a test: score | 295 (1260 without the 30 fps mode) | 1684 | $\color{red}{\downarrow\ \textsf{82\\%}}$ |

<sub><sup><b>1</b></sup> From Wayland traces of single runs (`WAYLAND_DEBUG`, commits against `wp_presentation` feedback), not the suite; ranges are over runs.</sub>

<sub><sup><b>2</b></sup> brwsr's page draws at the display's rate, but the GPU can't keep up: a quarter to half of its frames are replaced before they're shown (89 to 123 shown per second, against Chrome's 83). Hence its power.</sub>

<sub><sup><b>3</b></sup> brwsr blocks ads on them; Chrome ran without an ad blocker.</sub>

<sub><sup><b>4</b></sup> brwsr draws a page at 30 fps while its frames change 2% of it or less. MotionMark lowers its load when the frame rate drops, which shrinks the changes further, so its Multiply and Suits tests end at almost nothing. With that mode off, brwsr scores 1260. Speedometer scores the same either way.</sub>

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
