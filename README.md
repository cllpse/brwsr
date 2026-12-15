<img alt="preview" src="assets/preview.png" />

<p align="center">
  <img src="assets/brwsr.svg" width="128" height="128" alt="brwsr">
</p>

<p align="center">
  A web browser for <a href="https://omarchy.org">Omarchy</a>: Chrome's engine in a native Wayland window, with a toolbar that takes its look from your theme.
</p>

<h1 align="center">brwsr</h1>

<p align="center">
  <a href="#install">Install</a>&nbsp; <a href="#features">Features</a>&nbsp; <a href="#privacy">Privacy</a>&nbsp; <a href="#settings">Settings</a>&nbsp; <a href="#performance">Performance</a>&nbsp; <a href="docs/how-it-works.md">How it works</a>
</p>

> [!IMPORTANT]
> **Proton Pass is off by default.** brwsr can install the Proton Pass extension for password autofill, but doesn't until you turn it on: check **Proton Pass** in `brwsr://settings`, then start brwsr again. Upgrading from 0.15 or earlier, where it was always installed, removes it at the next start until you check it; your sign-in to Proton stays in your profile for when you do.

## Features

- **Chrome's engine.** Pages render in Chromium 158 through [CEF](https://github.com/chromiumembedded/cef), with the same Blink and V8 as Chrome 158, so sites work as they do there. The window and toolbar are Rust (GPUI), and Chromium's frames go to the compositor without a copy, at 165 fps on a 4K display.
- **One row.** The tabs share a row with the buttons, and the tab in front is the address field, as in Safari's Compact tab layout.
- **Smart Search.** Click the tab in front to type: it completes sites you visit often, suggests pages and past searches from your history, and searches DuckDuckGo, Google, or an engine you add. A keyword searches another engine once: `w Copenhagen` or `Copenhagen !w` searches Wikipedia, `g` Google, `gh` GitHub, `aw` the Arch Wiki; Settings lists them all.
- **Your desktop's look.** Colors and font come from the Omarchy theme, animations take Hyprland's timings, and pages that have a dark look use it under a dark theme. Under a dark theme, pages also load on the theme's background rather than flashing white; a page that sets no background of its own shows on it too. All of it follows a theme change at once.
- **Ad and tracker blocking**, built in: uBlock Origin's default lists, through Brave's adblock-rust. Ads on other sites get no cookies, so they can't follow you from site to site, and every site is told you don't want your data sold or shared (Global Privacy Control).
- **Tooltips**: a page's tooltip shows by the pointer, as a link or button describes itself on hover.
- **Sleeping tabs**: a tab you haven't looked at for 30 minutes gives up its memory and processes, and loads again when you come back to it. Restored tabs load when first shown.
- **Force dark mode**: under a dark theme, a toolbar button or key forces dark mode on pages that have no dark look of their own, per site, and remembers the choice for the site.
- **Clean addresses**: the Smart Search field leaves tracking parameters (`utm_source`, `gclid`, `fbclid` and the like) out of a page's address, so copying it copies a clean link.
- **Proton Pass**, for password autofill, off until you turn it on in Settings: then installed from the Chrome Web Store and kept up to date. Sign in from its icon in a login field.
- **History, bookmarks and downloads**, at `brwsr://history`, `brwsr://bookmarks` and `brwsr://downloads`. Downloads save to `~/Downloads` without asking; clicking one shows it in the file manager. The toolbar's downloads button turns blue for a download you haven't seen on that page yet.
- **Keeps the display awake** while the tab in front plays a video, and only then.

### What you get from Chromium

brwsr has the web platform of Chrome 158, but not Chrome's own UI. CEF draws pages into brwsr's window, with no Chrome window around them, so features that need Chrome's dialogs or prompts are missing.

**Works:**

- **Sign-in flows.** Google sign-in and "Sign in with…" or OAuth pop-ups open as tabs that report back to the page that opened them and close when done. Sessions and cookies last across restarts.
- **Video and audio codecs.** H.264, HEVC and AAC, which the official CEF builds leave out, so MP4 video plays (Google Photos, Twitch). brwsr ships CEF built with them by [cllpse/brwsr-cef](https://github.com/cllpse/brwsr-cef). VP9, AV1 and Opus as well; VP9 decodes on the GPU, and 4K at 60 fps plays without dropped frames.
- **DRM-protected media**, through Widevine as in Chrome on Linux. Chromium downloads the Widevine module from Google in its first minute, and it's in use from the next start.
- **Printing**, through the desktop's print dialog.
- **Uploads and saving files**, through the desktop's file chooser: files, folders, and pages that save a file where you choose.
- **Passkeys** on a security key or a phone: Chromium's own passkey dialog opens as a window of its own. There's no passkey store on the computer itself.
- **WebGL**, page fullscreen, several downloads at once, and text, images and files copied and pasted between pages and other apps.

**Missing:**

- Extensions other than Proton Pass.
- Camera, microphone, location and notifications. There's no prompt to ask you with, so pages are refused, and video calls can't use your camera or microphone.
- Find in page and a DevTools window.
- Ad blocking's scriptlets, `$redirect` and procedural filters, and turning blocking off for a site.

## Privacy

History, bookmarks, downloads and settings stay on your computer, in `~/.local/share/brwsr`. There's no account and no sync, and brwsr sends no usage statistics or crash reports. Sites' icons come from the sites themselves, when you visit them.

**Incognito**: Ctrl+Shift+N, or Omarchy's private-window key (Super+Shift+Alt+B), opens an incognito window, its tabs in an outline led by a mask, with cookies and site data of its own, kept in memory and gone when it closes. It saves no history, open tabs, favicons or downloads list; files you download stay in `~/Downloads`. Ad blocking works there as in other windows. It has no settings: it uses yours as they were when it opened, and has no settings button or page. Turning ad blocking off for a site there lasts until incognito closes. Proton Pass isn't loaded in it, as Chrome runs no extension in incognito by default. Suggestions still come from your ordinary history and bookmarks, and a bookmark added or removed in incognito is kept, as in Chrome.

**Tracking**, measured on 28 sites in December 2026: with ad blocking off, 19 of 26 sites other than Google's sent requests to Google, 15 of them before their cookie banner was answered; one doubleclick ID went out from 14 sites, and Google traded IDs with other ad exchanges 113 times. brwsr, by default and without taking anything away from a site:

- **blocks ads and trackers**: about 70% fewer requests to Google, and 36% fewer requests overall;
- **sends no cookies with ad and analytics requests from inside another site**, nor saves theirs: Google's ad and analytics servers and the exchanges it shares IDs with. Logins, embedded videos, payments and reCAPTCHA keep their cookies;
- **sends Global Privacy Control** (`Sec-GPC: 1`, `navigator.globalPrivacyControl`), which several US states require sites to honor;
- **holds back Chromium's own calls to Google** that brwsr doesn't use: the AI Mode check at every start, a fingerprint of every form a page has sent to Google's autofill server (about three a site), the network time, reliability reports about Google's sites, `<a ping>` click pings, and the Privacy Sandbox's ad APIs (Topics, Protected Audience, Attribution Reporting).

Each can be turned off in Settings.

Besides the pages you open, brwsr connects to:

- **The search engine**, DuckDuckGo unless you choose another, for searches from the Smart Search field and for the start page.
- **The ad block lists' hosts** (`ublockorigin.github.io`, `easylist.to`, `pgl.yoyo.org`): brwsr checks every hour and downloads a list again when it expires, after a few days.
- **Google's extension update service**, once a day, to keep Proton Pass up to date, while it's turned on.
- **Google, for the Chromium services brwsr keeps**: Safe Browsing's lists of dangerous sites, component updates (Widevine, certificate revocation lists and similar data) and the spell-check dictionary. None of them carries cookies.

## Settings

`brwsr://settings` (the gear) sets:

- **Position**: the toolbar at the top or the bottom of the window.
- **Display on top**: the toolbar floats over the page, which scrolls under it, instead of taking a row of its own. At the top, pages make room for it; at the bottom, it rises above what stays put there, such as a cookie banner or a message field. Floating, it slides out of sight while another window has the focus, and shows one of three ways:
  - **Always shown** (the default).
  - **Hidden while reading**: it slides away as you scroll down or type, and comes back as you scroll up, point at the edge it hid behind, press Ctrl+L or switch tabs.
  - **Small until used**: just the site's name, until you point at it or press Ctrl+L.
- **Small instead of rising**: at the bottom, the toolbar turns small, as small until used, where the page keeps something under it, instead of rising above it.
- **Buttons**: hide any of back, forward, reload, new tab, downloads, bookmarks and history, and the tabs' close and bookmark buttons. The settings button always shows.
- **Search engine**: DuckDuckGo, Google, or one you add with a name, a keyword and its address with `%s` for the search (a SearXNG instance, say). Keywords can be turned off.
- **Privacy**: ad and tracker blocking, no cookies for ads on other sites, and Global Privacy Control, which change at once; and Chromium's calls to Google, which change when brwsr starts again. All on by default.
- **Generic hiding rules** (off by default): the lists' rules that name ads by their look on any site also hide elements, as in uBlock Origin unless "Ignore generic cosmetic filters" is checked. Off, only the rules for the site you're on hide elements, and a page that builds many elements takes up to a third less time.
- **Ad blocking off for a site**, from the toolbar's shield button.
- **Secure connections first** (on by default): an `http://` address tries `https://` first, and falls back where the site has none. On restart.
- **Clean addresses** (on by default).
- **New tab**: nothing (the field, to type in), the search engine, the sites you visit most, or an address.
- **Sleep tabs** (on by default), and **Load tabs when shown** (on by default) for restored tabs.
- **Pages**: tooltips (on by default); forced dark pages, per site, while the theme is dark (off by default for every site), and its toolbar button (hidden by default, and shown only under a dark theme) with its key; smooth scrolling (on by default) and no autoplay (on by default: nothing plays before you click in the page), on restart.
- **Keys**: each of the shortcuts below but Esc can be changed, given none, or set back.
- **Zoom**: the size pages open at: 100%, 110%, 125%, 150% (the default) or 200%. It takes effect when brwsr starts again.
- **Continue where you left off** (off by default): opens the tabs that were open when brwsr last closed as it starts. Off, Ctrl+Shift+T opens them, as in Chrome.
- **Proton Pass** (off by default): installs it, and keeps it up to date; unchecked, it's removed. Either takes effect when brwsr starts again.

Pages open at 150% zoom unless Settings has another, as in Chrome with its default zoom at 150%.

## Install

brwsr needs Omarchy on x86-64. It's tested on AMD graphics (Radeon 780M); other GPUs are untested. Download `brwsr-<version>-x86_64.tar.zst` from the [releases](https://github.com/cllpse/brwsr/releases), then:

```sh
tar -xf brwsr-0.16.12-x86_64.tar.zst
brwsr-0.16.12-x86_64/install.sh
```

It installs for your user, without root, and adds brwsr to the app launcher. A newer release's `install.sh` updates it, and `install.sh --uninstall` removes it; your profile in `~/.local/share/brwsr` stays either way.

To make it the default browser, run `xdg-settings set default-web-browser brwsr.desktop`, which is what `omarchy default browser` does. Links from other apps then open as tabs in its window.

## Keys and mouse

| Keys | Does |
|---|---|
| Ctrl+T, Ctrl+W | New tab, close tab |
| Ctrl+Shift+N | Incognito window (in one, a new tab) |
| Ctrl+Shift+T | Reopen the tab closed last; after those since the start, the tabs open when brwsr last closed |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+Shift+Page Up, Page Down | Move the tab left, right |
| Ctrl+L | Edit the address |
| Ctrl+R, F5 | Reload |
| Ctrl+Shift+R, Shift+F5, Ctrl+F5 | Reload without the cache |
| Alt+Left, Alt+Right, or the mouse's side buttons | Back, forward |
| Ctrl+D | Bookmark the page |
| Ctrl+0 | Zoom back to the default (150% unless set) |
| None until set | Force dark mode on or off for this site (dark themes only) |
| F11 | Fullscreen |
| Ctrl+Shift+I, F12 | Developer tools: DevTools for the page, in a tab after it; again, to close them |
| Esc | Leave a page's fullscreen |

- **Tabs**: middle-click or right-click to close, double-click to duplicate, drag to reorder (a drag starts once the pointer has moved 10 px, the desktop's drag distance, so a click that moves a little is still a click). Right-click a tab's close button to close all the others, or hold the right button on a tab for a second to close the tabs to its right. Closing the tab in front brings the one to its right forward. Past what fits, tabs scroll sideways with the wheel.
- **Links**: Ctrl+click, middle-click or right-click opens a background tab after the current one; Ctrl+Shift+click opens it in front.
- **Right-click** a text field for Undo, Redo, Cut, Copy, Paste and Select All; right-click selected text to copy it or search for it. Anywhere in a page, the menu ends with Inspect, which opens DevTools on what's under the pointer. In DevTools, right-click shows DevTools' own menus.
- **Marks**: an asterisk on a tab you haven't looked at yet, a speaker on one playing sound.

## Performance

Against Google Chrome, which renders with the same Blink and V8, so the differences are mostly everything around them: Chrome 159 here, a version ahead of brwsr's Chromium 158. Measured on 12 December 2026, on a Ryzen 7 8745HS with Radeon 780M graphics and a 4K display at 165 Hz; one round of `bench/suite.py`, three for Speedometer. Lower is better, except frame rates and scores. The last column compares brwsr with Chrome: a green ↑ where brwsr does better, by how much, a red ↓ where it does worse, and a gray none where the two are within 5% of each other.

| | brwsr | Chrome | Difference |
|---|---|---|---|
| Startup: launch to window | 0.28 s | 0.36 s | $\color{green}{\uparrow\ \textsf{22\\%}}$ |
| Memory: one page open | 182 MB | 217 MB | $\color{green}{\uparrow\ \textsf{16\\%}}$ |
| 20 popular sites: load time<sup><b>1</b></sup> | 5.5 s | 6.8 s | $\color{green}{\uparrow\ \textsf{19\\%}}$ |
| 20 popular sites: memory<sup><b>1</b></sup> | 2.50 GB | 2.84 GB | $\color{green}{\uparrow\ \textsf{12\\%}}$ |
| Scrolling: frame rate, frame time (95th percentile) | 165 fps, 6.2 ms | 165 fps, 6.2 ms | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| Scrolling: power | 14.2 W | 14.7 W | $\color{darkgray}{\textsf{none}}$ |
| 4K video at 60 fps: frames dropped, power | 0, 11.7 W | 0, 11.9 W | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| 40 tabs at rest: CPU | 3.2% | 9.2% | $\color{green}{\uparrow\ \textsf{65\\%}}$ |
| WebGL: frame rate, power | 161 fps, 22.8 W | 160 fps, 23.2 W | $\color{darkgray}{\textsf{none}}$, $\color{darkgray}{\textsf{none}}$ |
| Speedometer 3.1: JavaScript and DOM<sup><b>2</b></sup> | 25.6 | 31.7 | $\color{red}{\downarrow\ \textsf{19\\%}}$ |
| MotionMark 1.3.1: graphics | 1615 | 1722 | $\color{red}{\downarrow\ \textsf{6\\%}}$ |

<sub><sup><b>1</b></sup> brwsr blocks ads on them; Chrome ran without an ad blocker.</sub>

<sub><sup><b>2</b></sup> The median of three runs; each run's own margin is about ±6. brwsr's ad blocking and page scripts don't affect it: it scores the same without them.</sub>

All the measurements, what each one means, and how they're taken: [docs/benchmarks.md](docs/benchmarks.md).

## How it works

Each tab is a CEF browser that Chromium draws straight into brwsr's window, in a Wayland subsurface, and commits to the compositor itself, as Chrome does: page frames pass through neither brwsr nor a copy, and brwsr's own window isn't redrawn for them. What brwsr draws over a page, such as the floating toolbar, goes in a subsurface of its own above it. brwsr tells pages truthfully whether they're on screen and focused, so a background tab never starts its video on its own.

The details, and why each part works the way it does: [docs/how-it-works.md](docs/how-it-works.md).

## Working on it

What went into each release: [CHANGELOG.md](CHANGELOG.md).

`./run.sh` builds brwsr and runs it from the tree. [AGENTS.md](AGENTS.md) covers building, the code map, threads, environment switches, measuring and releasing.

## License

MIT; see `LICENSE`. Releases include the notices of what they're built from: `CREDITS.html` for Chromium, and `THIRD-PARTY-NOTICES.txt` for CEF, the Rust crates and the Material Symbols icons. The ad block lists are downloaded, not shipped, and have their own licenses (GPLv3 for uBlock Origin's, GPLv3 or CC BY-SA for EasyList's).
