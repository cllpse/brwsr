# brwsr against Chrome

The full results behind the [README](../README.md)'s table.

## How it's measured

With `bench/suite.py` (see [AGENTS.md](../AGENTS.md)) on 12 December 2026: one round, three for Speedometer, on a Ryzen 7 8745HS with Radeon 780M graphics and a 4K display at 165 Hz, under Hyprland. Chrome is Google Chrome 159.0.8154.58, a version ahead of brwsr's Chromium 158. Each browser ran alone, its window filling an empty workspace. CPU is the browser's processes, where 100% is one core. Power is the chip's package power (CPU, GPU and memory), for the whole machine. Memory is all the browser's processes; graphics memory, the VRAM and GTT it added. Differences of a few percent are noise.

The last column compares brwsr with Chrome, as the README's does: a green ↑ where brwsr does better, by how much of Chrome's figure, a red ↓ where it does worse, and a gray none where the two are within 5% of each other. Lower is better, except frame rates, frames shown and scores. Where a cell has two figures, each is compared; a range is compared by its middle, and Speedometer's three runs by their medians.

## Results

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
| Speedometer 3.1 | JavaScript and DOM work: score, three runs | 25.1, 25.6, 25.9 | 31.3, 31.7, 32.1 | $\color{red}{\downarrow\ \textsf{19\\%}}$ |
| MotionMark 1.3.1 | Graphics under load, shortened to 8 s a test: score | 1615 ± 9% | 1722 ± 12% | $\color{red}{\downarrow\ \textsf{6\\%}}$ |

<sub><sup><b>1</b></sup> Chrome's power with audio was 7.5 W the day before; something else in Chrome was busy this round.</sub>

<sub><sup><b>2</b></sup> brwsr blocks ads on them; Chrome ran without an ad blocker. The CPU and power once loaded swing widely between rounds in every browser, and aren't listed.</sub>

## brwsr 0.16.12, the toolbar above the page against on top of it

With `bench/suite.py --only brwsr` and `--only brwsr-floating` on 15 December 2026, on the same machine: brwsr 0.16.12 alone, without Chrome, one round each, one Speedometer run each. The first has the toolbar above the page (the default), the second displayed on top of it at the bottom, always shown. Against the table above, the first is within a round's noise everywhere; the 20 sites' memory is higher, but real sites change from day to day and between rounds.

| Metric | Toolbar above the page | On top, at the bottom | Difference |
|---|---|---|---|
| Startup: window, page loaded | 0.25 s, 0.29 s | 0.25 s, 0.27 s | none |
| Startup: memory | 183 MB | 179 MB | none |
| Startup: graphics memory | 443 MB | 634 MB | 191 MB more on top: the toolbar's overlay buffers |
| Scroll: frame rate, frame time 95th percentile | 165, 6.2 ms | 165, 6.2 ms | none |
| Scroll: CPU, GPU busy, power | 17%, 32%, 14.1 W | 18%, 34%, 14.5 W | a little more on top: the compositor draws one more surface |
| WebGL: frame rate, frame time 99th percentile | 165, 6.2 ms | 160, 12.1 ms | one frame in a hundred took two refreshes on top; one round, so it may be a single stall |
| 4K video: frames, dropped, power | 60, 0, 11.6 W | 60, 0, 11.8 W | none |
| Audio: CPU, power | 3.2%, 6.5 W | 3.3%, 6.5 W | none |
| 40 tabs: load time, CPU after, memory | 0.8 s, 4.3%, 1131 MB | 0.8 s, 4.1%, 1136 MB | none |
| 20 sites: load time, memory | 5.9 s, 2832 MB | 5.4 s, 2607 MB | within real sites' swing |
| Speedometer 3.1 | 25.7 | 26.1 | none |
| MotionMark 1.3.1 | 1527 ± 6% | 1568 ± 9% | none |
