<p align="center">
  <img src="assets/brwsr.svg" width="256" height="256" alt="brwsr">
</p>

<h1 align="center">brwsr</h1>

<p align="center">
  A web browser for <a href="https://omarchy.org">Omarchy</a>: Chrome's engine in a native Wayland window, with a toolbar that takes its look from your theme.
</p>

<p align="center">
  <a href="#install">Install</a> · <a href="#features">Features</a> · <a href="#privacy">Privacy</a> · <a href="#settings">Settings</a> · <a href="#performance">Performance</a> · <a href="docs/how-it-works.md">How it works</a>
</p>

## Features

- **Chrome's engine.** Pages render in Chromium 158 through CEF, with the same Blink and V8 as Chrome 158, so sites work as they do there. The window and toolbar are Rust (GPUI), and Chromium's frames go to the compositor without a copy, at 165 fps on a 4K display.
- **One row.** The tabs share a row with the buttons, and the tab in front is the address field, as in Safari's Compact tab layout.
- **Smart Search.** Click the tab in front to type: it completes sites you visit often, suggests pages and past searches from your history, and searches Google.
- **Your desktop's look.** Colors and font come from the Omarchy theme, animations take Hyprland's timings, and pages that have a dark look use it under a dark theme. All three follow a theme change at once.
- **Ad and tracker blocking**, built in: uBlock Origin's default lists, through Brave's adblock-rust.
- **Proton Pass**, for password autofill, installed from the Chrome Web Store and kept up to date. Sign in from its icon in a login field.
- **History, bookmarks and downloads**, at `brwsr://history`, `brwsr://bookmarks` and `brwsr://downloads`. Downloads save to `~/Downloads` without asking.
- **Keeps the display awake** while the tab in front plays a video, and only then.

### What you get from Chromium

brwsr has the web platform of Chrome 158, but not Chrome's own UI. CEF draws pages off screen, with no Chrome window around them, so features that need Chrome's dialogs or prompts are missing.

**Works:**

- **Sign-in flows.** Google sign-in and "Sign in with…" or OAuth pop-ups open as tabs that report back to the page that opened them and close when done. Sessions and cookies last across restarts.
- **Video and audio codecs.** H.264, HEVC and AAC, which the official CEF builds leave out, so MP4 video plays (Google Photos, Twitch). brwsr ships CEF built with them by [cllpse/brwsr-cef](https://github.com/cllpse/brwsr-cef). VP9, AV1 and Opus as well; VP9 decodes on the GPU, and 4K at 60 fps plays without dropped frames.
- **DRM-protected media**, through Widevine as in Chrome on Linux. Chromium downloads the Widevine module from Google in its first minute, and it's in use from the next start.
- **Printing**, through the desktop's print dialog.
- **Passkeys** on a security key or a phone: Chromium's own passkey dialog opens as a window of its own. There's no passkey store on the computer itself.
- **WebGL**, page fullscreen, several downloads at once, and text copied and pasted between pages and other apps.

**Missing:**

- Extensions other than Proton Pass.
- Camera, microphone, location and notifications. There's no prompt to ask you with, so pages are refused, and video calls can't use your camera or microphone.
- Find in page, a DevTools window and private windows. Omarchy's private-window key (Super+Shift+Alt+B) opens an ordinary tab.
- Copying images and files between pages and other apps; text works.
- Ad blocking's scriptlets, `$redirect` and procedural filters, and turning blocking off for a site.

## Privacy

History, bookmarks, downloads and settings stay on your computer, in `~/.local/share/brwsr`. There's no account and no sync, and brwsr sends no usage statistics or crash reports. Sites' icons come from the sites themselves, when you visit them.

Besides the pages you open, brwsr connects to:

- **Google**, for searches from the Smart Search field and for the start page.
- **The ad block lists' hosts** (`ublockorigin.github.io`, `easylist.to`, `pgl.yoyo.org`): brwsr checks every hour and downloads a list again when it expires, after a few days.
- **Google's extension update service**, once a day, to keep Proton Pass up to date.
- **Google, for Chromium's own services**, as Chrome does: Safe Browsing's lists of dangerous sites, component updates (Widevine, certificate revocation lists and similar data), the spell-check dictionary, the network time, and `www.google.com` at start.

## Settings

`brwsr://settings` (the gear) sets:

- **Position**: the toolbar at the top or the bottom of the window.
- **Display on top**: the toolbar floats over the page, which scrolls under it, instead of taking a row of its own. At the top, pages make room for it; at the bottom, it rises above what stays put there, such as a cookie banner or a message field. Floating, it shows one of three ways:
  - **Always shown** (the default).
  - **Hidden while reading**: it slides away as you scroll down or type, and comes back as you scroll up, point at the edge it hid behind, press Ctrl+L or switch tabs.
  - **Small until used**: just the site's name, until you point at it or press Ctrl+L.
- **Buttons**: hide any of back, forward, reload, new tab, downloads, bookmarks and history, and the tabs' close and bookmark buttons. The settings button always shows.

Pages open at 150% zoom, as in Chrome with its default zoom at 150%.

## Install

brwsr needs Omarchy on x86-64. It's tested on AMD graphics (Radeon 780M); other GPUs are untested. Download `brwsr-<version>-x86_64.tar.zst` from the [releases](https://github.com/cllpse/brwsr/releases), then:

```sh
tar -xf brwsr-0.14.0-x86_64.tar.zst
brwsr-0.14.0-x86_64/install.sh
```

It installs for your user, without root, and adds brwsr to the app launcher. A newer release's `install.sh` updates it, and `install.sh --uninstall` removes it; your profile in `~/.local/share/brwsr` stays either way.

To make it the default browser, run `xdg-settings set default-web-browser brwsr.desktop`, which is what `omarchy default browser` does. Links from other apps then open as tabs in its window.

## Keys and mouse

| Keys | Does |
|---|---|
| Ctrl+T, Ctrl+W | New tab, close tab |
| Ctrl+Shift+T | Reopen the tab closed last |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+Shift+Page Up, Page Down | Move the tab left, right |
| Ctrl+L | Edit the address |
| Ctrl+R, F5 | Reload |
| Alt+Left, Alt+Right, or the mouse's side buttons | Back, forward |
| Ctrl+D | Bookmark the page |
| Ctrl+0 | Zoom back to 150% |
| F11 | Fullscreen |
| Esc | Leave a page's fullscreen |

- **Tabs**: middle-click or right-click to close, double-click to duplicate, drag to reorder. Right-click a tab's close button, or hold the right button on a tab for a second, to close all the others. Past what fits, tabs scroll sideways with the wheel.
- **Links**: Ctrl+click, middle-click or right-click opens a background tab after the current one; Ctrl+Shift+click opens it in front.
- **Right-click** a text field for Undo, Redo, Cut, Copy, Paste and Select All; right-click selected text to copy it or search Google for it.
- **Marks**: an asterisk on a tab you haven't looked at yet, a speaker on one playing sound.

## Performance

Against Google Chrome on the same Chromium version, so Blink and V8 are the same and the differences are everything around them. Measured with brwsr 0.4.0 on a Ryzen 7 8745HS with Radeon 780M graphics and a 4K display at 165 Hz; medians of 3 rounds of `bench/suite.py`. Lower is better, except frame rates and scores. The last column is brwsr's figure against Chrome's: −36% means 36% less than Chrome.

| | brwsr | Chrome | brwsr vs Chrome |
|---|---|---|---|
| Startup: launch to window | **0.23 s** | 0.36 s | −36% |
| Startup: memory, one page open | **179 MB** | 229 MB | −22% |
| Scrolling: frame rate | 165 fps | 165 fps | 0% |
| Scrolling: frame commit to screen | **8.4–8.9 ms** | 12.1 ms | −31% to −26% |
| Scrolling: CPU, power | 28%, 28.4 W | **17%, 21.1 W** | +65%, +35% |
| 4K video at 60 fps: frames dropped, power | 0, 18.9 W | 0, **17.8 W** | 0, +6% |
| 40 tabs at rest: CPU | **2.9%** | 9.8% | −70% |
| 20 popular sites loaded: memory (1) | **2.57 GB** | 2.77 GB | −7% |
| Speedometer 3.1 | 23.3 ± 6.3 | **29.9 ± 7.6** | −22% |
| MotionMark 1.3.1 (2) | 295 | **1684** | −82% |

1. brwsr blocks ads on them; Chrome ran without an ad blocker.
2. brwsr draws a page at 30 fps while its frames change little, which saves power on small animations (Wikipedia's pulsing dot kept the GPU 20% busy at 165 Hz). MotionMark lowers its load as the frame rate drops, so its scenes shrink to almost nothing. Without that mode, brwsr scores 1260.

All 47 measurements, what each one means, and how to run them: [docs/benchmarks.md](docs/benchmarks.md).

## How it works

Each tab is a CEF browser rendering off screen. Chromium draws into GPU buffers (dmabufs), and brwsr hands each one to the compositor in a Wayland subsurface: a frame is an attach and a commit, with no copy and no redraw of brwsr's own window. brwsr times Chromium's frames to land about 2 ms before each vblank, and tells pages truthfully whether they're on screen and focused, so a background tab never starts its video on its own.

The details, and why each part works the way it does: [docs/how-it-works.md](docs/how-it-works.md).

## Working on it

`./run.sh` builds brwsr and runs it from the tree. [AGENTS.md](AGENTS.md) covers building, the code map, threads, environment switches, measuring and releasing.

## License

MIT; see `LICENSE`. Releases include the notices of what they're built from: `CREDITS.html` for Chromium, and `THIRD-PARTY-NOTICES.txt` for CEF, the Rust crates and the Material Symbols icons. The ad block lists are downloaded, not shipped, and have their own licenses (GPLv3 for uBlock Origin's, GPLv3 or CC BY-SA for EasyList's).
