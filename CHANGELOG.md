# Changelog

What went into each release, newest first. Each version's page on [GitHub's releases](https://github.com/cllpse/brwsr/releases) has its archive, install steps and known limits.

## Unreleased

- **The floating toolbar's outline.** A faint dark edge sets the toolbar displayed on top of the page apart from the page under it, in light and dark themes.

## 0.16.12 (15 December 2026)

- **Force dark mode, per site.** The Dark pages button forces dark mode on the site in front, and is shown only under a dark theme: it starts off, remembers its choice for that site across quits, and a different site's tab is unaffected until forced there. The Dark pages setting no longer darkens every site by itself; it allows the button.
- **No white flash under a dark theme.** Pages load on the theme's background, in new tabs and in open ones as the theme changes. A page that sets no background of its own shows on it too.
- **Tabs.** Holding the right button on a tab closes the tabs to its right, not all the others; right-clicking a tab's close button still closes the others. Closing a tab in the background leaves the tab in front, and what has the focus, as they were; closing the tab in front brings the one to its right forward, as in Chrome. Tabs sleep after 30 minutes unlooked at, not 10.
- **Focus.** Keyboard shortcuts work after clicking into a page. The floating toolbar stays when a tab closes in the active window, and comes and goes at once as the window gains or loses focus, rather than sliding.
- **Typing in the floating toolbar's field.** What the input method composes itself (fcitx5's Unicode input, emoji, other scripts) reaches the field, and copying from it works with the pointer outside the window. In a page, the input method is Chromium's alone.
- Scrolling on the toolbar no longer moves the page when the pointer leaves.
- **Faster suggestions and startup.** The smart search field no longer refolds all of history on every keystroke, favicons load and save off the main thread, the theme is read off it too, and history, ad blocking and the toolbar do less work per frame and per request: the toolbar may show GPUI Kit's default colors for a moment at startup, until the theme lands.
- **Pages with many elements run faster.** The ad block lists' generic hiding rules, which name ads by their look on any site, are off unless turned on in Settings, as with uBlock Origin's "Ignore generic cosmetic filters": on a page that builds thousands of elements they added about half again to its time. Off, a blocked ad can leave an empty space where the site's own rules don't hide it.

## 0.16.10 (13 December 2026)

- Chromium 158.0.8127.108, through CEF 158.0.7.
- **No white flash under a dark theme**: a tab opening or waking from sleep shows the theme's background until its page draws, rather than white.
- Keep the floating bottom toolbar visible after refocusing when a page would push it offscreen.
- **Search engines**: DuckDuckGo is the default, and Google is built in. Add any engine in Settings with a name, a keyword and its address.
- **Keywords** search another engine once: `w Copenhagen` or `Copenhagen !w` searches Wikipedia, `g` Google, `gh` GitHub, `aw` the Arch Wiki, and 25 more, listed in Settings.
- **Less tracking, nothing broken.** Ads on other sites get no cookies, so they can't follow you from site to site; sites are told you don't want your data sold or shared (Global Privacy Control); and Chromium no longer calls Google to check for AI Mode, look up forms, ask the time or report on Google's sites, nor sends link pings or offers the Privacy Sandbox's ad APIs. Ad blocking can be turned off and on in Settings. Each is on by default and can be turned off there.
- **Tooltips**: a page's tooltip shows by the pointer.
- **Sites only on `http://` open again.** Chromium 158 turned on HTTPS-First's balanced mode by itself, which asks before such a site on a warning page brwsr doesn't have, so they ended on an error page. Now `http://` tries `https://` first and quietly falls back, as Chrome does, and can be turned off in Settings.
- **Sleeping tabs**: a tab not looked at for 10 minutes frees its memory and loads again when shown. Tabs restored at start load when first shown.
- **Ad blocking off for a site**, with the toolbar's new shield button.
- **Dark pages**: pages without a dark look can be darkened while the theme is dark, or by a toolbar button (hidden until shown in Settings) or a key.
- **New tab page**: choose what opens in new tabs and at startup when no tabs are restored. Open a blank page, the search engine, the sites visited most, or an address.
- **Keys** can be changed in Settings.
- **Clean addresses**: the Smart Search field leaves tracking parameters out, so copied links are clean.
- **No autoplay** until you click in a page, and smooth scrolling can be turned off (both on restart).
- History keeps a page for 90 days after its last visit.
- **Settings, regrouped**: Toolbar, Search, Privacy, Tabs, Pages, Keys and Extensions, in a column of rounded tables with quieter descriptions, the keywords in a grid, and an "On restart" tag on the settings that wait for one.
- The history, bookmarks, downloads and settings pages' buttons are pills in the theme's colors: green for the main action, red for removing, gray for the rest.
- **Sites can no longer read your history or bookmarks.** Any page could fetch brwsr://history and brwsr://bookmarks and read them whole, or tell which sites you'd visited from the new tab page's favicons. brwsr's pages now answer only a tab opening them, and each other.
- A key taken from a shortcut in Settings stops running it at once, rather than at the next start.
- A site with ad blocking turned off is left alone from the moment it's opened, not only once it has loaded.
- Typing in the Smart Search field is quick again with a long history.
- Closing or leaving the settings page while it waits for a shortcut's new keys no longer leaves the keys stuck on later settings pages.
- Pressing Ctrl+Shift+N twice quickly no longer breaks the incognito window that was starting.
- **Bookmarks from incognito are kept**: a page bookmarked in an incognito window used to lose its bookmark when the window closed. Now it's saved, and shows in ordinary windows at once.
- **No settings in incognito**: an incognito window uses your settings as they were when it opened, and has no settings button or page. Turning ad blocking off for a site there lasts until incognito closes. A change made in the ordinary window reaches incognito once all its windows are closed and one is opened again.
- An added search engine whose keyword has a quote or angle bracket no longer breaks the settings page.
- **Developer tools**: Ctrl+Shift+I or F12 opens DevTools for the page in a tab after it, and closes them again; **Inspect**, last in a page's right-click menu, opens them on what's under the pointer. Right-click in DevTools shows its own menus, with Edit as HTML, Copy selector and the rest. The keys can be changed in Settings.

## 0.16.9 (12 December 2026)

- An incognito window's tabs are on a pill of the theme's text color, a mask before them, instead of in a capsule.

## 0.16.8 (12 December 2026)

- An incognito window's tabs sit in a capsule of the theme's text color, its mask in the toolbar's.
- The selected rows of the history, bookmarks and downloads pages are in the theme's accent.

## 0.16.7 (12 December 2026)

- **Incognito windows.** Ctrl+Shift+N, or Omarchy's private-window key, opens an incognito window, its tabs in an outline led by a mask: cookies and site data of its own, kept in memory and gone when it closes, and no history, open tabs or downloads list saved. Ad blocking works there too, and settings are shared: a change in either window shows in both.
- The speaker on a tab playing sound is in the theme's orange (the accent where a theme has none).

## 0.16.6 (12 December 2026)

- **No more see-through flash on a new page.** Until Chromium draws a page's first frame, its area is white, as in Chrome, rather than showing the desktop through the window.
- **The toolbar on top of the page leaves while the window isn't focused**, and comes back when it is: Hyprland makes an unfocused window translucent, and the page showed through the toolbar.

## 0.16.5 (12 December 2026)

- **Restore last time's tabs.** After a restart, Ctrl+Shift+T reopens the tabs that were open when brwsr closed, once the tabs closed since the start are reopened, as in Chrome. They're saved as they change, so they also survive a crash.
- **Continue where you left off**, a new setting (off by default): last time's tabs open as brwsr starts.
- **A pacman package recipe**, `brwsr-bin`, in `packaging/aur`, to build with `makepkg -si`.

## 0.16.4 (12 December 2026)

- **Pages draw at the display's rate, as in Chrome.** The 30 fps mode for pages that change little is gone: small animations are smooth, and MotionMark scores 1615 where 0.16.3 scored 423 (Chrome 159: 1722).
- New benchmarks against Chrome 159.

## 0.16.3 (12 December 2026)

- **Downloading from Google Photos no longer closes its tab.**
- **New downloads show in blue**: the downloads button takes the accent color until you've seen the download on the downloads page.

## 0.16.2 (12 December 2026)

- **Clicking a download shows it in the file manager**, selected in its folder, rather than opening it.

## 0.16.1 (12 December 2026)

- **Reload without the cache** with Ctrl+Shift+R, Shift+F5 or Ctrl+F5.

## 0.16.0 (12 December 2026)

- **Proton Pass is off by default**, with a checkbox in Settings. Upgrading removes it until you check it.
- **Pages' zoom is a setting**: 100% to 200%, 150% by default.
- **Small instead of rising**: at the bottom, the toolbar can turn small rather than rise above a banner.
- **A click on a tab stays a click**: dragging starts after 10 px, the desktop's drag distance, not 2 px.

## 0.15.0 (11 December 2026)

- **Pages draw straight into brwsr's window**, through a Wayland embedding added to CEF, rather than off screen and drawn again: scrolling now takes the same CPU and power as Chrome.
- **Images and files copy and paste** between pages and other apps.
- **Uploads and saving files work**, through the desktop's file chooser.
- The floating toolbar moves out of a banner's way at once.
- The mouse's back and forward buttons go one page, not two.
- No more crash on quit.
- Wayland only: the X11 backend is gone.

## 0.14.0 (11 December 2026)

- **H.264, AAC and HEVC play**, from CEF built with the proprietary codecs: Google Photos videos, Twitch and other MP4 video.
- **Sign-in windows work**: a window a page opens is a tab that can report back to it and closes when done.
- No more crash on pages that sign in with a Google account (FedCM is off).
- **The display stays awake** while the tab in front plays a video.
- Google answers in your desktop's language.
- A redrawn icon.

## 0.13.0 (10 December 2026)

- **The toolbar can float on top of the page at the top too**, and pages make room for it.
- **Simpler settings**: Display on top, Position, and always shown, hidden while reading or small until used.
- On top at the bottom, the toolbar always keeps clear of what stays at the bottom of the page.
- Lighter scripts for finding what's under the toolbar.

## 0.12.2 (10 December 2026)

- Small until used shrinks as soon as the pointer leaves, and no longer blinks over the active tab.
- Out of the way keeps the toolbar further clear of what it rises above.

## 0.12.1 (10 December 2026)

- **The toolbar at the bottom animates** between its places and sizes, with the desktop's timings.

## 0.12.0 (9 December 2026)

- **Six ways for the toolbar at the bottom to keep out of the page's way**: over the page, below it, hidden while reading, told to pages, out of the way, or small until used.
- The performance log records the toolbar's setting.

## 0.11.1 (9 December 2026)

- The bottom toolbar setting no longer warns of a performance cost, which 0.11.0 removed.

## 0.11.0 (9 December 2026)

- **Faster with the toolbar at the bottom**: it sits in a layer of its own above the page, so pages go straight to the screen.
- In an unfocused window, the blurred desktop shows through pages, as through other windows.

## 0.10.0 (9 December 2026)

- **New tabs are marked with an asterisk** rather than an accent-colored title.
- **A performance log**, with `BRWSR_PERF_LOG=1`, summarized by `bench/perf.py`.

## 0.9.0 (9 December 2026)

- **Copy and paste with other apps**, both ways.
- **An edit menu in text fields**: Undo, Redo, Cut, Copy, Paste and Select All.
- A slimmer floating toolbar.

## 0.8.0 (8 December 2026)

- **Pages follow dark mode** under a dark Omarchy theme, and switch along with it.
- New icons; bookmarking is a star.
- Tab hover shades come from the theme's colors.

## 0.7.1 (8 December 2026)

- Holding the right button on a tab closes the others after one second, not one and a half.

## 0.7.0 (8 December 2026)

- **Your most-visited sites** list in the Smart Search field before you type.
- **Favicons in suggestions**, kept in your profile.
- A click outside the field leaves it.
- Cleaner suggestions and a lighter tab hover.

## 0.6.0 (8 December 2026)

- **The mouse's back and forward buttons** work anywhere in the window.
- **Hold the right button on a tab** to close all the others.
- Closing the tab in front brings the one to its left to the front.
- Quieter marks on new tabs, and a lighter context menu.

## 0.5.0 (8 December 2026)

- **Tab gestures**: middle- or right-click closes, double-click duplicates.
- **Tabs scroll** sideways when more than fit, and new tabs stand out.
- Links opened from one page line up in the order you opened them.
- **A floating toolbar at the bottom.**
- **Can be the default browser**: links from other apps open as tabs.
- Pages are told truthfully when they're hidden or focused.
- Tab and Shift+Tab move between a page's fields.

## 0.4.1 (7 December 2026)

- The arrow cursor on tabs, rather than a hand.

## 0.4.0 (7 December 2026)

- **Downloads**, saved without asking, listed at `brwsr://downloads`.
- **Settings** at `brwsr://settings`: the toolbar under the page, and which buttons show.
- **A smoother toolbar while pages load**: Chromium runs on a thread of its own.
- Snappier scrolling, tabs that switch at once, and page fullscreen.
- Less power: pages draw at 30 fps while little of them changes.
- A new icon.

## 0.3.1 (6 December 2026)

- Right-click a tab to duplicate it.

## 0.3.0 (6 December 2026)

- **cllpse-browser is now brwsr**: the app, its command, launcher entry, profile folder (`~/.local/share/brwsr`), pages (`brwsr://`) and environment variables (`BRWSR_*`).

## 0.1.0 and 0.2.0, as cllpse-browser (6 December 2026)

- **The first releases**: Chromium through CEF in a Rust (GPUI) window, on Wayland, styled from the Omarchy theme.
- Tabs beside the Smart Search field, with history suggestions and inline completion.
- History and bookmarks, Ctrl+D and Ctrl+Shift+T.
- Ad and tracker blocking, and Proton Pass from the Chrome Web Store.
- 0.2.0: Ctrl+clicked and middle-clicked links open in a tab directly after the current one, rather than in the current tab, and a new icon.
