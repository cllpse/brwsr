//! The browser window, modelled on Safari's "Compact Mode" (see README.md):
//! one toolbar row with back/forward/reload, the tabs, and new tab,
//! bookmarks and history (see `toolbar.rs`; colors and font follow the
//! desktop's theme, see `theme.rs`). The active tab is
//! the smart search field: it shows the page's title, and its URL while
//! focused. Activating a tab focuses it with the URL selected. Inactive tabs
//! share the room equally, shrinking as more are opened, down to their
//! favicons (see `tab_widths.rs`). Tabs can be dragged into another order. Each tab owns a `WebView`; only the active one is
//! shown.
//!
//! `BrowserWindow` is the window's root: the toolbar above the active page.
//! The toolbar (`Browser`, which also owns the tabs) is a cached view, so the
//! page's frames (up to the display's refresh rate) don't rebuild it.

use crate::{
    client::SharedState,
    downloads,
    engines::Searcher,
    fades::Fades,
    favicons,
    library, motion, pages,
    session::Session,
    settings::{self, Button, Position, Show, Toggle},
    theme::Look,
    toolbar::{self, Icon, icon, icon_button, pill},
    menu::ContextMenu,
    subsurface::Overlay,
    suggest::{self, Kind, Suggestions, search_url, to_url},
    tab_widths::{self, Target},
    webview::{EditCommand, RightClick, WebView, WebViewEvent},
};
use gpui_kit::{
    component::{
        Icon as KitIcon, IconName,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;

/// Between the tabs' pill and its tabs: as between the other pills and
/// their buttons, so tabs are as tall as the buttons.
pub(crate) const TAB_INSET: f32 = toolbar::PILL_PADDING;

/// The active tab's focus ring, around it in the inset.
const RING_WIDTH: f32 = 2.;

/// A tab's height, and the radius that rounds its ends.
pub(crate) const TAB_HEIGHT: f32 = toolbar::PILL_HEIGHT - 2. * TAB_INSET;
pub(crate) const TAB_RADIUS: f32 = TAB_HEIGHT / 2.;

/// Before a tab's favicon slot, and after the active tab's bookmark toggle,
/// so both sit as far from the tab's ends.
pub(crate) const TAB_PADDING: f32 = 10.;

/// How far an inactive tab's hover goes from the pill toward the buttons'
/// hover: a little lighter, so #EDEDED in the light theme it was set for
/// (pill #F6F6F6, hover #E6E6E6), and as much subtler in a dark one.
const TAB_HOVER: f32 = 9. / 16.;

/// An inactive tab's background while hovered, and a dragged tab's.
fn tab_hover(look: &Look) -> Hsla {
    look.pill.blend(look.hover.opacity(TAB_HOVER))
}

/// Between tabs. A separator between inactive tabs is drawn in it, in the
/// middle; beside the active tab, its ring takes part of it.
const TAB_GAP: f32 = 8.;

/// Where tabs go on past an end of their pill, they fade out across its
/// rounded end, which also shows there are more.
const TABS_FADE: f32 = toolbar::PILL_HEIGHT / 2.;

/// The line between two inactive tabs.
const SEPARATOR_WIDTH: f32 = 2.;
const SEPARATOR_HEIGHT: f32 = 22.;

/// Between the window's edges and the pills, and between pills.
const TOOLBAR_PADDING: f32 = 10.;
const PILL_GAP: f32 = 20.;
/// An incognito window's tabs' pill is in `Look::incognito`, and a mask
/// leads its tabs, as far from the pill's edge as from the first tab, at the
/// design's size, 1.25 times, as the toolbar's are.
const INCOGNITO_ICON: f32 = 30.;
const INCOGNITO_LEAD: f32 = 15.;
/// The room the mask takes in the pill, before the tabs.
const INCOGNITO_ROOM: f32 = INCOGNITO_LEAD - TAB_INSET + INCOGNITO_ICON + INCOGNITO_LEAD;

/// Floating over the page, the toolbar is this far from the window's bottom
/// or top edge, and this share of the window's width in from each side.
const FLOATING_EDGE: f32 = 48.;
const FLOATING_SIDE: f32 = 0.15;

/// How far past the floating toolbar its part of the window, shown above the
/// page (see `subsurface::Overlay`), reaches: past its shadow, which reaches
/// 32 px below it (8 px down, 6 px spread and three times its 6 px blur, in
/// `toolbar::elevation_5`) and less elsewhere.
const SHADOW_REACH: f32 = 40.;

/// The floating toolbar's outline: a pixel of black over its own color, so
/// its edge stands out a little from the page under it, in any theme. More
/// over a dark bar than a light one, as the same darkening shows less there.
fn floating_outline(bar: Hsla) -> Hsla {
    hsla(0., 0., 0., if bar.l < 0.5 { 0.35 } else { 0.1 })
}

/// How far the shadow of the context menu and of the suggestions reaches past
/// them: 19 px below (4 px down, 3 px spread and three times the 4 px blur
/// of `toolbar::elevation_3`), less elsewhere.
const MENU_SHADOW_REACH: f32 = 24.;

/// `child`, and its shadow `reach` around it, shown above the page by
/// `overlay` (see `subsurface::Overlay`), taking the pointer's input where
/// the child is.
/// Each overlay shows its part of GPUI's frame, shadows and all. Where a
/// part (the menu, the suggestions) and the toolbar's overlay `toolbar`
/// overlap, both showed the same pixels, one subsurface over the other: the
/// shadows there were drawn twice, darker, with an edge where the toolbar's
/// overlay begins. The part's own then stops where the toolbar's begins,
/// which shows the rest once.
fn clear_of(part: Bounds<Pixels>, toolbar: Option<Bounds<Pixels>>) -> Bounds<Pixels> {
    let Some(toolbar) = toolbar else { return part };
    let spans = toolbar.left() <= part.left() && toolbar.right() >= part.right();
    if !spans || toolbar.top() >= part.bottom() || toolbar.bottom() <= part.top() {
        return part;
    }
    let (top, bottom) = if toolbar.top() > part.top() {
        (part.top(), toolbar.top())
    } else if toolbar.bottom() < part.bottom() {
        (toolbar.bottom(), part.bottom())
    } else {
        return part;
    };
    Bounds::from_corners(point(part.left(), top), point(part.right(), bottom))
}

/// Shows `child` above the page, in `overlay`, clear of the toolbar's
/// overlay (see `clear_of`).
fn lift(child: impl IntoElement, overlay: Overlay, reach: f32, toolbar: Overlay) -> AnyElement {
    lift_with(child, overlay, reach, toolbar, true)
}

/// As `lift`, but where `input` is false, the pointer's input goes on to
/// what's under it (the page, for a tooltip).
fn lift_with(child: impl IntoElement, overlay: Overlay, reach: f32, toolbar: Overlay, input: bool) -> AnyElement {
    div()
        .relative()
        .flex()
        .child(child)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let shown = clear_of(bounds, toolbar.shown());
                    if !input {
                        return overlay.paint(shown, Bounds::default(), window);
                    }
                    let input = bounds.dilate(px(-reach));
                    // What of it the toolbar's overlay shows takes input there.
                    if shown != bounds
                        && let Some(theirs) = toolbar.shown()
                    {
                        let lent = input.intersect(&theirs);
                        if lent.size.width > px(0.) && lent.size.height > px(0.) {
                            toolbar.lend_input(lent);
                        }
                    }
                    overlay.paint(shown, input.intersect(&shown), window)
                },
            )
            .absolute()
            .top(px(-reach))
            .left(px(-reach))
            .right(px(-reach))
            .bottom(px(-reach)),
        )
        .into_any_element()
}

/// The widest the small toolbar's site gets; longer ones end in an
/// ellipsis.
const SMALL_SITE_WIDTH: f32 = 320.;

/// The floating toolbar's padding around its pills, the same on all sides:
/// 2 px less than the full-width toolbar's.
const FLOATING_PADDING: f32 = TOOLBAR_PADDING - 2.;

/// The toolbar's height, floating or not, and its padding around the pills.
fn toolbar_height(floats: bool) -> f32 {
    if floats {
        toolbar::PILL_HEIGHT + 2. * FLOATING_PADDING
    } else {
        toolbar::HEIGHT
    }
}

fn toolbar_padding(floats: bool) -> f32 {
    if floats { FLOATING_PADDING } else { TOOLBAR_PADDING }
}

/// The toolbar's width in a window `window_width` wide. The floating
/// toolbar's sides are rounded to whole pixels: on a display at scale 1, an
/// edge between pixels is drawn blurred.
fn toolbar_width(window_width: f32, floats: bool) -> f32 {
    if floats {
        window_width - 2. * (window_width * FLOATING_SIDE).round()
    } else {
        window_width
    }
}

/// How many closed tabs can be reopened.
const CLOSED_TABS_KEPT: usize = 25;

/// A search's text, as the page's context menu shows it.
const SEARCH_LABEL_CHARS: usize = 30;

/// How long the pointer rests on something before its tooltip shows: GTK's
/// and Chromium's half second.
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
/// A tooltip is this far below the pointer, clear of the cursor's arrow.
const TOOLTIP_BELOW: f32 = 20.;
const TOOLTIP_WIDTH: f32 = 480.;
const TOOLTIP_PADDING: f32 = 4.;

/// The field's hint, naming the search engine.
fn placeholder(engine: &str) -> String {
    format!("Search {engine} or type a URL")
}

/// The key of the active tab's hover controls' fade: its id with this bit.
const ACTIVE_CONTROLS: u64 = 1 << 63;

/// The suggestions' width, twice the active tab's narrowest, whatever the
/// tab's own; their corners, and their rows'.
const SUGGESTIONS_WIDTH: f32 = 2. * tab_widths::ACTIVE_MIN;
const SUGGESTIONS_RADIUS: f32 = 12.;
const SUGGESTION_RADIUS: f32 = SUGGESTIONS_RADIUS - TAB_INSET;

actions!(
    browser,
    [
        NewTab,
        CloseTab,
        FocusAddress,
        Reload,
        ForceReload,
        GoBack,
        GoForward,
        NextTab,
        PreviousTab,
        MoveTabLeft,
        MoveTabRight,
        ToggleBookmark,
        ToggleFullscreen,
        ReopenTab,
        ResetZoom,
        NewIncognitoWindow,
        ToggleDarkPages,
        ToggleDevTools
    ]
);

/// A shortcut's action, by its name in `keys::SHORTCUTS`.
fn shortcut_action(name: &str) -> Option<Box<dyn gpui_kit::Action>> {
    Some(match name {
        "new-tab" => Box::new(NewTab),
        "close-tab" => Box::new(CloseTab),
        "reopen-tab" => Box::new(ReopenTab),
        "focus-address" => Box::new(FocusAddress),
        "reload" => Box::new(Reload),
        "force-reload" => Box::new(ForceReload),
        "go-back" => Box::new(GoBack),
        "go-forward" => Box::new(GoForward),
        "next-tab" => Box::new(NextTab),
        "previous-tab" => Box::new(PreviousTab),
        "move-tab-left" => Box::new(MoveTabLeft),
        "move-tab-right" => Box::new(MoveTabRight),
        "toggle-bookmark" => Box::new(ToggleBookmark),
        "toggle-fullscreen" => Box::new(ToggleFullscreen),
        "reset-zoom" => Box::new(ResetZoom),
        "new-incognito-window" => Box::new(NewIncognitoWindow),
        "toggle-dark-pages" => Box::new(ToggleDarkPages),
        "dev-tools" => Box::new(ToggleDevTools),
        _ => return None,
    })
}

/// The shortcuts' keys as last bound.
#[derive(Default)]
struct BoundKeys(Vec<Vec<String>>);

impl Global for BoundKeys {}

/// Binds the shortcuts' keys as the settings say, when they've changed
/// since last bound (see `keys.rs`).
fn bind_shortcuts(cx: &mut App) {
    let keys = crate::keys::current(&settings::lock());
    if cx.try_global::<BoundKeys>().is_some_and(|bound| bound.0 == keys) {
        return;
    }
    let mut bindings = Vec::new();
    let bind = |key: &str, action: Box<dyn gpui_kit::Action>, cx: &App| {
        KeyBinding::load(key, action, None, false, None, cx)
            .map_err(|error| eprintln!("brwsr: can't bind {key}: {error}"))
            .ok()
    };
    // A default, or a key bound before, no longer a shortcut's goes to the
    // page: bindings only add up, so each has to be undone.
    let before = cx.try_global::<BoundKeys>().map(|bound| bound.0.concat()).unwrap_or_default();
    let defaults = crate::keys::SHORTCUTS.iter().flat_map(|shortcut| shortcut.defaults.iter().copied());
    for key in defaults.chain(before.iter().map(String::as_str)) {
        bindings.extend(bind(key, Box::new(NoAction), cx));
    }
    for (shortcut, keys) in crate::keys::SHORTCUTS.iter().zip(&keys) {
        for key in keys {
            if let Some(action) = shortcut_action(shortcut.name) {
                bindings.extend(bind(key, action, cx));
            }
        }
    }
    cx.bind_keys(bindings);
    cx.set_global(BoundKeys(keys));
}

/// The settings changed: the keys and dark pages follow (see
/// `toolbar::watch`).
pub fn settings_changed(cx: &mut App) {
    bind_shortcuts(cx);
    crate::dark::follow_settings();
}

pub fn init(cx: &mut App) {
    bind_shortcuts(cx);
    crate::dark::follow_settings();
    cx.bind_keys([
        // GPUI Kit's window root takes Tab and Shift+Tab to move the focus
        // between its controls; in a page, they move it between the page's.
        KeyBinding::new("tab", NoAction, Some(crate::webview::KEY_CONTEXT)),
        KeyBinding::new("shift-tab", NoAction, Some(crate::webview::KEY_CONTEXT)),
    ]);
    toolbar::watch(cx);
}

/// A page's fullscreen, while it lasts.
#[derive(Clone, Copy)]
struct PageFullscreen {
    /// Whether the window was fullscreen already, so it stays so after.
    window_was: bool,
    /// Whether the window has been seen fullscreen since: once it has, the
    /// window leaving fullscreen (F11, the compositor) ends the page's too.
    window_is: bool,
}

struct Tab {
    /// Stays the same while the tab moves around.
    id: u64,
    /// `None` until the tab first navigates: a new tab has no browser. Nor
    /// has a sleeping one (`asleep`).
    view: Option<Entity<WebView>>,
    /// The page of a tab asleep: its browser closed to free its process,
    /// it loads again when shown (see `sleep_tabs`), as does a tab opened
    /// again as brwsr starts until first shown.
    asleep: Option<Asleep>,
    /// When the tab was last in front; `None` while it is.
    left: Option<Instant>,
    /// The tab (by id) and page a link was opened from into this tab: links
    /// opened from the same page line up after it in order.
    opener: Option<(u64, String)>,
    /// The page last recorded in history for this tab.
    visited: Option<Arc<str>>,
    /// Whether the tab's next page came from the smart search field, which
    /// history counts as typed.
    typed: bool,
    /// Opened, and not yet in front: it shows a mark beside its icon, to
    /// tell it from the tabs looked at.
    fresh: bool,
    _subscription: Option<Subscription>,
}

/// A sleeping tab's page.
struct Asleep {
    url: Arc<str>,
    title: String,
}

impl Tab {
    /// The tab's page's address: its view's, or a sleeping tab's.
    fn url(&self, cx: &App) -> Option<Arc<str>> {
        match (&self.view, &self.asleep) {
            (Some(view), _) => Some(view.read(cx).url()),
            (None, Some(asleep)) => Some(asleep.url.clone()),
            (None, None) => None,
        }
    }

    fn title(&self, cx: &App) -> String {
        if let (None, Some(asleep)) = (&self.view, &self.asleep) {
            return if asleep.title.trim().is_empty() {
                Url::parse(&asleep.url).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default()
            } else {
                asleep.title.clone()
            };
        }
        let Some(view) = &self.view else {
            return "New Tab".into();
        };
        let view = view.read(cx);
        let title = view.title();
        if !title.trim().is_empty() && !title.starts_with("http") {
            return title;
        }
        Url::parse(&view.url())
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or(title)
    }
}

pub struct BrowserWindow {
    browser: Entity<Browser>,
    /// Show the floating toolbar, the context menu and the suggestions
    /// above the page, which Chromium draws in a subsurface (see embed.rs).
    overlay: Overlay,
    menu_overlay: Overlay,
    suggestions_overlay: Overlay,
    tooltip_overlay: Overlay,
    /// The page's tooltip, and since when the pointer has rested on it.
    tooltip: Option<(String, Instant)>,
    /// The floating toolbar's distance from the window's edge, on its way
    /// to its place (see `floating.rs`).
    slide: crate::floating::Tween,
    /// Whether the window was active at the last draw: a change snaps
    /// the toolbar in or out at once instead of animating it.
    was_active: bool,
    /// The settings as of their generation, for the per-frame reads.
    settings_snapshot: Option<SettingsSnapshot>,
    _observe: Subscription,
}

impl BrowserWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let browser = cx.new(|cx| Browser::new(window, cx));
        // The active tab may have changed.
        let observe = cx.observe(&browser, |_, _, cx| cx.notify());
        // The floating toolbar leaves as the window loses focus, and comes
        // back as it gets it again.
        cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
        Self {
            browser,
            overlay: Overlay::new(),
            menu_overlay: Overlay::new(),
            suggestions_overlay: Overlay::new(),
            tooltip_overlay: Overlay::new(),
            tooltip: None,
            slide: crate::floating::Tween::new(FLOATING_EDGE),
            was_active: window.is_window_active(),
            settings_snapshot: None,
            _observe: observe,
        }
    }

    /// Opens what a later launch of brwsr asked for (`arguments`, URLs or
    /// searches): each in a tab in front, as a link from another app, or a
    /// new tab if it gave none, as Chrome opens a window. The window comes
    /// forward (Omarchy's Hyprland grants that: `focus_on_activate`).
    pub fn open_launched(&mut self, arguments: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.browser.update(cx, |browser, cx| {
            if arguments.is_empty() {
                browser.open_tab(None, window, cx);
            }
            for argument in arguments {
                browser.open_tab(Some(to_url(&argument)), window, cx);
            }
        });
        window.activate_window();
    }

    /// The active page's tooltip by the pointer, once it has rested on it
    /// for `TOOLTIP_DELAY`, above the page; it lets the pointer's input
    /// through to the page.
    fn render_tooltip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tooltips = refresh_snapshot(&mut self.settings_snapshot).tooltips;
        let text = tooltips
            .then(|| self.browser.read(cx).active_view().map(|view| view.read(cx).tooltip()))
            .flatten()
            .filter(|text| !text.trim().is_empty());
        let Some(text) = text else {
            self.tooltip = None;
            self.tooltip_overlay.hide();
            return None;
        };
        let since = match &self.tooltip {
            Some((shown, since)) if *shown == text => *since,
            _ => {
                let now = Instant::now();
                self.tooltip = Some((text.clone(), now));
                // Drawn again once it's due.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TOOLTIP_DELAY).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
                now
            }
        };
        if since.elapsed() < TOOLTIP_DELAY {
            self.tooltip_overlay.hide();
            return None;
        }
        let look = cx.global::<Look>().clone();
        let tip = div()
            .max_w(px(TOOLTIP_WIDTH))
            .px(px(TAB_PADDING))
            .py(px(TOOLTIP_PADDING))
            .rounded(px(SUGGESTION_RADIUS))
            .bg(look.bar)
            .text_color(look.text)
            .text_size(toolbar::text_size(&look))
            .shadow(toolbar::elevation_3())
            .child(text);
        let tip = lift_with(tip, self.tooltip_overlay.clone(), MENU_SHADOW_REACH, self.overlay.clone(), false);
        // Below the pointer, clear of the cursor, as the desktop's tooltips.
        let at = window.mouse_position() + point(px(0.), px(TOOLTIP_BELOW));
        Some(
            deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(tip))
                .with_priority(1)
                .into_any_element(),
        )
    }
}

/// Leave room above a banner's buttons, but keep the toolbar at its usual
/// edge if the page leaves no room to lift it without clipping it.
fn floating_offset(lift: f32, height: f32, viewport_height: f32) -> f32 {
    if lift > 0. {
        let raised = lift + TOOLBAR_PADDING + FLOATING_EDGE / 2.;
        if raised + height <= viewport_height {
            return FLOATING_EDGE.max(raised);
        }
    }
    FLOATING_EDGE
}

/// An action handler that runs `f` on the browser.
fn forward<A: Action>(
    browser: &Entity<Browser>,
    f: fn(&mut Browser, &mut Window, &mut Context<Browser>),
) -> impl Fn(&A, &mut Window, &mut App) + 'static {
    let browser = browser.downgrade();
    move |_, window, cx| {
        let _ = browser.update(cx, |browser, cx| f(browser, window, cx));
    }
}

/// A listener for the mouse's back or forward button over the window's own
/// surfaces (the toolbar, and what it draws over the page): `go` on the
/// active page, on release, as in Chromium. Over the page, Chromium
/// navigates on them itself, and embed.rs doesn't pass them on.
fn navigate(
    browser: &Entity<Browser>,
    go: fn(&WebView),
) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
    let browser = browser.downgrade();
    move |_, _, cx| {
        let _ = browser.update(cx, |browser, cx| browser.with_active_view(cx, go));
    }
}

impl Render for BrowserWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::drawn();
        let _render = crate::perf::time(crate::perf::Section::Render);
        let tooltip = self.render_tooltip(window, cx);
        let browser = &self.browser;
        let bar = cx.global::<Look>().bar;
        let page_fullscreen = browser.update(cx, |browser, cx| browser.page_fullscreen(window, cx));
        let suggestions_overlay = self.suggestions_overlay.clone();
        let toolbar_overlay = self.overlay.clone();
        let suggestions =
            browser.update(cx, |browser, cx| browser.render_suggestions(suggestions_overlay, toolbar_overlay, window, cx));
        if suggestions.is_none() {
            self.suggestions_overlay.hide();
        }
        let page = browser.read(cx).active_view().cloned();
        let context_menu = browser
            .read(cx)
            .context_menu
            .as_ref()
            .map(|shown| (shown.position, shown.menu.clone()));
        if context_menu.is_none() {
            self.menu_overlay.hide();
        }
        let (at_bottom, floats, show, place, shrinks) = {
            let snapshot = refresh_snapshot(&mut self.settings_snapshot);
            (
                snapshot.position == Position::Bottom,
                snapshot.floats,
                snapshot.show,
                snapshot.toolbar_key,
                snapshot.shrinks,
            )
        };
        let toolbar = (!page_fullscreen).then(|| {
            browser.clone().cached(
                StyleRefinement::default()
                    .w_full()
                    .h(px(toolbar_height(floats)))
                    .flex_none(),
            )
        });
        // On top of the page, pages are looked through for what the toolbar
        // rises above at the bottom (see `floating.rs`), or make room for it
        // at the top (`top.rs`).
        let height = toolbar_height(true);
        let scale = window.scale_factor();
        crate::client::set_dodge(
            (floats && at_bottom).then_some([FLOATING_SIDE, FLOATING_EDGE * scale, height * scale]),
        );
        let room = (FLOATING_EDGE + height + TOOLBAR_PADDING) * scale;
        crate::client::set_room((floats && !at_bottom).then_some([room, FLOATING_SIDE]));
        // Above the page, below it, or floating over its top or bottom. The
        // page's subsurface would hide a floating toolbar, so the toolbar is
        // shown above it too (see subsurface::Overlay).
        let mut away = false;
        let (above, below, floating, lifted) = if !floats && !at_bottom {
            (toolbar, None, None, None)
        } else if !floats {
            (None, toolbar, None, None)
        } else {
            let window_width = window.viewport_size().width / px(1.);
            let side = px((window_width - toolbar_width(window_width, true)) / 2.);
            // How far from its edge of the window it heads, and how it moves
            // there: out of sight, shadow and all, while hidden or while the
            // window isn't focused (Hyprland makes an unfocused window
            // translucent, every surface of it, and the toolbar over a page
            // shouldn't show the page through it), leaving and
            // coming back as a window closes and opens; at the bottom, above
            // what the page keeps under it, as a window moves; else its
            // place.
            // Small instead of rising (`Toggle::Shrink`), it stays at its
            // place, and the toolbar view turns small instead.
            let lift = if at_bottom && !shrinks {
                page.as_ref().map_or(0., |page| page.read(cx).lift()) / scale
            } else {
                0.
            };
            let hidden = show == Show::Hide && browser.read(cx).hiding.hidden();
            let active = window.is_window_active();
            // No animation for leaving or coming back: the toolbar is
            // simply gone while unfocused, and simply there on return.
            // Animating it in both directions only delayed both.
            let focus_changed = active != self.was_active;
            self.was_active = active;
            let (to, motion) = if hidden || !active {
                (-(height + SHADOW_REACH), motion::CLOSE)
            } else {
                let to = floating_offset(lift, height, window.viewport_size().height / px(1.));
                (to, if self.slide.target() < 0. { motion::OPEN } else { motion::RESIZE })
            };
            let now = Instant::now();
            let at = self.slide.at(to, motion, now, cx.reduce_motion() || focus_changed);
            if self.slide.moving(now) {
                window.request_animation_frame();
            }
            away = at != FLOATING_EDGE || (show == Show::Small && browser.read(cx).small);
            let floating = toolbar.filter(|_| at + height + SHADOW_REACH > 0.).map(|toolbar| {
                div()
                    .absolute()
                    .when(at_bottom, |this| this.bottom(px(at)))
                    .when(!at_bottom, |this| this.top(px(at)))
                    .left(side)
                    .right(side)
                    .h(px(height))
                    .child(toolbar)
            });
            // Its part of the window, what of it is on the window.
            let (low, high) = ((at - SHADOW_REACH).max(0.), at + height + SHADOW_REACH);
            let overlay = (floating.is_some() && high > low).then(|| self.overlay.clone());
            // Where the toolbar is, as it last drew: the pointer's input
            // there goes to it over the page.
            let toolbar_bounds = browser.read(cx).floating_bounds.clone();
            let lifted = overlay.map(|overlay| {
                div()
                    .absolute()
                    .when(at_bottom, |this| this.bottom(px(low)))
                    .when(!at_bottom, |this| this.top(px(low)))
                    .left(side - px(SHADOW_REACH))
                    .right(side - px(SHADOW_REACH))
                    .h(px(high - low))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let input = toolbar_bounds.get().map_or_else(Bounds::default, |toolbar| {
                                    toolbar.intersect(&bounds)
                                });
                                overlay.paint(bounds, input, window)
                            },
                        )
                        .size_full(),
                    )
            });
            (None, None, floating, lifted)
        };
        crate::perf::toolbar(place, away);
        if lifted.is_none() {
            self.overlay.hide();
        }
        let (back, forth) = (
            MouseButton::Navigate(NavigationDirection::Back),
            MouseButton::Navigate(NavigationDirection::Forward),
        );
        v_flex()
            .size_full()
            // Over the floating toolbar, which occludes what's under it, the
            // window isn't hovered: those releases come as `on_mouse_up_out`.
            .on_mouse_up(back, navigate(browser, WebView::go_back))
            .on_mouse_up_out(back, navigate(browser, WebView::go_back))
            .on_mouse_up(forth, navigate(browser, WebView::go_forward))
            .on_mouse_up_out(forth, navigate(browser, WebView::go_forward))
            // An incognito window: from incognito, a new tab in it, which
            // is what starting another would do (see incognito.rs).
            .on_action(forward::<NewIncognitoWindow>(browser, |b, window, cx| {
                if crate::incognito::on() {
                    b.open_tab(None, window, cx);
                } else {
                    crate::incognito::open_window();
                }
            }))
            .on_action(forward::<NewTab>(browser, |b, window, cx| {
                b.open_tab(None, window, cx)
            }))
            .on_action(forward::<CloseTab>(browser, |b, window, cx| {
                b.close_tab(b.active, window, cx)
            }))
            .on_action(forward::<ReopenTab>(browser, Browser::reopen_tab))
            .on_action(forward::<FocusAddress>(browser, Browser::focus_address))
            .on_action(forward::<Reload>(browser, |b, _, cx| {
                b.with_active_view(cx, WebView::reload)
            }))
            .on_action(forward::<ForceReload>(browser, |b, _, cx| {
                b.with_active_view(cx, WebView::force_reload)
            }))
            .on_action(forward::<GoBack>(browser, |b, _, cx| {
                b.with_active_view(cx, WebView::go_back)
            }))
            .on_action(forward::<GoForward>(browser, |b, _, cx| {
                b.with_active_view(cx, WebView::go_forward)
            }))
            .on_action(forward::<ResetZoom>(browser, |b, _, cx| {
                b.with_active_view(cx, WebView::reset_zoom)
            }))
            .on_action(forward::<ToggleDarkPages>(browser, |b, _, cx| {
                let host = b.active_host(cx);
                crate::dark::toggle_for_host(host.as_deref());
                cx.notify();
            }))
            .on_action(forward::<NextTab>(browser, |b, window, cx| {
                let next = (b.active + 1) % b.tabs.len().max(1);
                b.activate(next, window, cx)
            }))
            .on_action(forward::<PreviousTab>(browser, |b, window, cx| {
                let len = b.tabs.len().max(1);
                b.activate((b.active + len - 1) % len, window, cx)
            }))
            .on_action(forward::<MoveTabLeft>(browser, |b, _, cx| {
                if b.active > 0 {
                    b.move_tab(b.active, b.active - 1, cx)
                }
            }))
            .on_action(forward::<MoveTabRight>(browser, |b, _, cx| {
                b.move_tab(b.active, b.active + 1, cx)
            }))
            .on_action(forward::<ToggleBookmark>(browser, |b, _, cx| {
                b.toggle_bookmark(cx)
            }))
            .on_action(forward::<ToggleDevTools>(browser, Browser::toggle_dev_tools))
            .on_action(|_: &ToggleFullscreen, window, _| window.toggle_fullscreen())
            .children(above)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    // While a tab has no page yet. Not under a page, whose
                    // subsurface GPUI doesn't draw under (see WebView::render),
                    // nor under the floating toolbar beside it, which is
                    // copied above the page with what's under it.
                    .map(|this| match page {
                        Some(page) => this.child(page),
                        None => this.bg(bar),
                    }),
            )
            .children(below)
            .children(lifted)
            .children(floating)
            .children(suggestions)
            .children(tooltip)
            .when_some(context_menu, |this, (position, menu)| {
                let menu = lift(menu, self.menu_overlay.clone(), MENU_SHADOW_REACH, self.overlay.clone());
                this.child(deferred(
                    anchored()
                        .position(position)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu),
                ))
            })
    }
}

/// The tabs and the toolbar that shows them.
pub struct Browser {
    tabs: Vec<Tab>,
    active: usize,
    /// The smart search field, shown in place of the active tab.
    address: Entity<InputState>,
    /// What the browser last put in the smart search field.
    address_text: String,
    /// The search engine the field's hint names (`Settings::search_engine`).
    search_engine: String,
    /// Whether the user started editing the field (typed, or clicked into
    /// it). Until then, the active tab can be dragged like any other.
    editing: bool,
    /// Closed tabs' places and pages, the last closed last, to reopen.
    closed: Vec<(usize, Arc<str>)>,
    /// The tabs open when brwsr last closed, until reopened: Ctrl+Shift+T
    /// opens them once `closed` is empty, as in Chrome (see `session.rs`).
    last_session: Option<Session>,
    /// The tabs as last saved, to save them again only when they change.
    saved_session: Session,
    /// The settings as of their generation, for the per-frame reads.
    settings_snapshot: Option<SettingsSnapshot>,
    /// The active tab's bookmarked mark, against its address and the
    /// bookmarks' generation: scanning the bookmarks each frame cost
    /// more than the mark is worth.
    bookmark_cache: Option<(Arc<str>, u64, bool)>,
    /// The tabs' addresses and which is in front as last checked: a
    /// cheap fingerprint (pointer clones) so most notifies skip
    /// building and comparing a Session of strings.
    session_urls: Vec<Arc<str>>,
    session_active: usize,
    /// Tabs closed as they turned out to be downloads, kept open out of
    /// sight until their downloads end: CEF stops reporting on a download
    /// once its browser closes.
    parked: Vec<Entity<WebView>>,
    /// Whether the pointer is over the active tab, and over its grab area
    /// (which hides the rest of the tab from the pointer).
    active_hovered: bool,
    grab_hovered: bool,
    /// The inactive tab under the pointer, whose separators are hidden.
    hovered_tab: Option<usize>,
    /// The active page is in its fullscreen: the window is fullscreen and
    /// the toolbar hidden (see `PageFullscreen`).
    page_fullscreen: Option<PageFullscreen>,
    /// The smart search field's suggestions.
    omnibox: Omnibox,
    /// Where the active tab was last drawn: suggestions show under it.
    active_tab_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the floating toolbar drew last, while pages are embedded (see
    /// `BrowserWindow::render`).
    floating_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    next_tab_id: u64,
    /// The page's context menu, while it's open.
    context_menu: Option<ShownMenu>,
    /// The tabs' widths over time, and the widths they last headed for.
    tab_widths: tab_widths::Animator,
    /// The hover controls' fades.
    fades: Fades,
    tab_target: Target,
    /// Widths kept after a tab was closed with the pointer, until the
    /// pointer leaves the tabs.
    frozen_widths: Option<Target>,
    /// What the tabs took of the toolbar last time, with the gaps and closed
    /// tabs' spaces between them; and what the floating toolbar keeps for
    /// them while widths are frozen.
    tabs_room: f32,
    kept_room: Option<f32>,
    /// How far the tabs are scrolled, when more than fit, and how far they
    /// can be once they stop moving.
    tab_scroll: tab_widths::Scroll,
    scroll_limit: f32,
    /// The active tab (its id and place) and the room for the tabs when the
    /// active tab was last scrolled into view; `None` to do so again.
    revealed: Option<(u64, usize, f32)>,
    /// The right button held on a tab (see `hold_right`).
    right_hold: Option<RightHold>,
    /// A press outside the active tab (by id) while its field has focus,
    /// which the field gives up once the press is handled (see
    /// `press_outside_address`).
    outside_press: Option<u64>,
    /// The tab (by id) a click last landed on, and when, while a second
    /// could make it a double-click (see `double_click`).
    first_click: Option<(u64, Instant)>,
    /// The toolbar hidden while reading (see `floating.rs`), and the page in
    /// front when it was last shown: a new page shows it.
    hiding: crate::floating::Hiding,
    hiding_url: Arc<str>,
    /// Small until used: whether the pointer is over the floating toolbar.
    toolbar_hovered: bool,
    /// Its way between small and full, from when it was first drawn
    /// floating; its width while small, which follows the site's as tabs'
    /// widths do; and whether it was last drawn less than full.
    morph: Option<crate::floating::Morph>,
    small_width: Option<crate::floating::Tween>,
    small: bool,
    /// Held while the tab in front plays a video, as Chrome's window holds
    /// one (see `video.rs`).
    keep_awake: crate::subsurface::KeepAwake,
    _subscriptions: Vec<Subscription>,
}

/// The right button held on a tab: since when, and whether it has closed
/// the other tabs.
struct RightHold {
    at: Instant,
    fired: bool,
}

/// How long the right button is held on a tab to close the tabs to its
/// right: as long
/// as a finger held on an iPhone's Home screen icon before the icons began to
/// wiggle for editing, about a second (Apple gives no figure; guides from
/// the iPhone 3G on say so). Since Haptic Touch (iOS 13) that hold first
/// opens a menu and takes 2-3 s, too slow here; it was 1.5 s.
const HOLD_TO_CLOSE_RIGHT: Duration = Duration::from_millis(1000);

/// How often tabs are looked at for sleep (see `sleep_tabs`).
const SLEEP_CHECK: Duration = Duration::from_secs(60);

/// What a new tab opens, if not the field alone (see `settings::NewTabPage`).
fn new_tab_page() -> Option<String> {
    let page = settings::lock().new_tab();
    match page {
        settings::NewTabPage::Blank => None,
        settings::NewTabPage::Engine => Some(Searcher::current().engine().home()),
        settings::NewTabPage::MostVisited => Some(pages::NEW_TAB_URL.into()),
        settings::NewTabPage::Address(url) => Some(url),
    }
}

/// How long a click on a tab waits for a second to make it a double-click:
/// GPUI's double-click time on Linux is 400 ms between presses, and a
/// button may be held a while.
const DOUBLE_CLICK: Duration = Duration::from_secs(1);

/// What the smart search field suggests while it's edited (see `suggest.rs`).
#[derive(Default)]
struct Omnibox {
    /// What was typed: the field's text without the inline completion.
    typed: String,
    suggestions: Suggestions,
    /// The sites visited most, before anything is typed, rather than
    /// suggestions (see `show_most_visited`).
    most_visited: bool,
    /// The row Enter opens: always one of the suggestions, none of the
    /// sites visited most until one is picked.
    selected: Option<usize>,
    /// Whether the key being handled deletes text, so nothing is completed
    /// after it.
    deleting: bool,
}

/// An open menu, and where its top-left corner is in the window.
struct ShownMenu {
    position: Point<Pixels>,
    menu: Entity<ContextMenu>,
    _dismissed: Subscription,
}

impl Browser {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let engine = Searcher::current().engine().name.clone();
        let address = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(&engine)));
        let this = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            // Before the field's own key bindings.
            cx.intercept_keystrokes(move |event, window, cx| {
                let _ = this.update(cx, |this, cx| this.intercept_key(event, window, cx));
            }),
        ];
        let mut browser = Self {
            tabs: Vec::new(),
            active: 0,
            address,
            address_text: String::new(),
            search_engine: settings::lock().search_engine().to_string(),
            editing: false,
            closed: Vec::new(),
            last_session: Session::last(),
            saved_session: Session::default(),
            session_urls: Vec::new(),
            session_active: 0,
            settings_snapshot: None,
            bookmark_cache: None,
            parked: Vec::new(),
            active_hovered: false,
            grab_hovered: false,
            hovered_tab: None,
            page_fullscreen: None,
            omnibox: Omnibox::default(),
            active_tab_bounds: Rc::default(),
            floating_bounds: Rc::default(),
            next_tab_id: 0,
            context_menu: None,
            tab_widths: tab_widths::Animator::default(),
            fades: Fades::default(),
            tab_target: tab_widths::target(0., 0, 0.),
            frozen_widths: None,
            tabs_room: 0.,
            kept_room: None,
            tab_scroll: tab_widths::Scroll::default(),
            scroll_limit: 0.,
            revealed: None,
            right_hold: None,
            outside_press: None,
            first_click: None,
            hiding: crate::floating::Hiding::default(),
            hiding_url: Arc::default(),
            toolbar_hovered: false,
            morph: None,
            small_width: None,
            small: false,
            keep_awake: crate::subsurface::KeepAwake::default(),
            _subscriptions: subscriptions,
        };
        // `browser [url or search]...` opens a tab for each, the first one
        // active, instead of the home page.
        let mut start: Vec<String> = std::env::args()
            .skip(1)
            .filter(|arg| !arg.starts_with("--"))
            .map(|arg| to_url(&arg))
            .collect();
        // Continuing where it left off, last time's tabs open first, the
        // one in front then in front, and links it was started with after
        // them, in front, as in Chrome.
        let restore = crate::settings::lock().is_on(Toggle::RestoreTabs);
        let restored = match browser.last_session.take() {
            Some(session) if restore => {
                browser.restore_session(&session, window, cx);
                true
            }
            last => {
                browser.last_session = last;
                false
            }
        };
        // Opened when the browser starts without a URL.
        if start.is_empty() && !restored {
            start.push(new_tab_page().unwrap_or_else(|| "about:blank".into()));
        }
        let first = browser.tabs.len();
        for url in &start {
            let ix = browser.tabs.len();
            browser.insert_tab(ix);
            browser.create_view(ix, url, window, cx);
        }
        let front = if start.is_empty() { browser.active } else { first };
        browser.activate(front, window, cx);
        // Saved as they change, from now on.
        cx.observe_self(|this, cx| this.save_session(cx)).detach();
        // Tabs left long enough fall asleep, looked for now and then.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SLEEP_CHECK).await;
                if this.update(cx, |this, cx| this.sleep_tabs(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        browser
    }

    /// Puts to sleep the tabs not in front for `settings::SLEEP_AFTER`: their
    /// browsers close, freeing their processes, and their pages load again
    /// when shown (`activate`). Not those playing sound or a video, nor
    /// those with a download going, which would stop, nor brwsr's own
    /// pages, which take nothing to keep.
    fn sleep_tabs(&mut self, cx: &mut Context<Self>) {
        if !settings::lock().is_on(Toggle::SleepTabs) {
            return;
        }
        let downloads = downloads::lock();
        let own = format!("{}://", pages::SCHEME);
        let mut slept = false;
        for tab in &mut self.tabs {
            let (Some(view), Some(left)) = (&tab.view, tab.left) else { continue };
            if left.elapsed() < settings::SLEEP_AFTER {
                continue;
            }
            let page = view.read(cx);
            let url = page.url();
            let busy = page.is_audible()
                || page.plays_video()
                || page.browser_id().is_some_and(|id| downloads.going_in(id));
            // DevTools couldn't load again, and needs its page awake.
            let dev_tools = crate::client::is_dev_tools(&url) || page.dev_tools().is_some();
            if busy || dev_tools || url.is_empty() || url.starts_with(&own) || &*url == "about:blank" {
                continue;
            }
            tab.asleep = Some(Asleep { url, title: page.title() });
            // Its browser closes as the view goes (`WebView::drop`).
            tab.view = None;
            tab._subscription = None;
            slept = true;
        }
        if slept {
            cx.notify();
        }
    }

    /// Opens the tabs of `session` after the others, hidden but the one in
    /// front, which comes to the front. A lone tab at the home page, or
    /// without a page, gives way to them, as Chrome's new tab page does.
    fn restore_session(&mut self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        let lone = self.tabs.len() == 1
            && self.tabs[0].asleep.is_none()
            && self.tabs[0].view.as_ref().is_none_or(|view| {
                let url = view.read(cx).url();
                url.is_empty() || &*url == "about:blank" || &*url == Searcher::current().engine().home().as_str()
            });
        if lone {
            self.tabs.clear();
            self.active = 0;
        }
        let first = self.tabs.len();
        // Those not in front can wait until shown, titled from history.
        let wait = settings::lock().is_on(Toggle::LoadWhenShown);
        for (i, url) in session.tabs.iter().enumerate() {
            let ix = self.tabs.len();
            self.insert_tab(ix);
            // Not new to the user: no unseen mark.
            self.tabs[ix].fresh = false;
            if wait && i != session.active {
                let title = library::lock().visited(url).map(|page| page.title.clone()).unwrap_or_default();
                self.tabs[ix].asleep = Some(Asleep { url: Arc::from(url.as_str()), title });
                continue;
            }
            let view = self.create_view(ix, url, window, cx);
            view.update(cx, |view, _| view.set_hidden(true));
        }
        // Widths kept for closing tabs under the pointer would leave them
        // no room.
        self.frozen_widths = None;
        self.activate(first + session.active, window, cx);
    }

    /// Saves the tabs, when they've changed (see `session.rs`). Not while
    /// the window has none, as its last tab closes: those it had stay.
    fn save_session(&mut self, cx: &App) {
        if self.tabs.is_empty() {
            return;
        }
        let urls: Vec<Arc<str>> = self
            .tabs
            .iter()
            .map(|tab| tab.url(cx).unwrap_or_default())
            .collect();
        if urls == self.session_urls && self.active == self.session_active {
            return;
        }
        self.session_urls = urls.clone();
        self.session_active = self.active;
        let session = Session::new(urls.iter().map(|url| url.as_ref()), self.active);
        if session.tabs.is_empty() || session == self.saved_session {
            return;
        }
        session.save();
        self.saved_session = session;
    }

    fn active_view(&self) -> Option<&Entity<WebView>> {
        self.tabs.get(self.active)?.view.as_ref()
    }

    /// The host of the tab in front's page, where it is a web site's:
    /// the site per-site choices (dark pages) are saved for.
    fn active_host(&self, cx: &App) -> Option<Arc<str>> {
        // The view's page host, as its address last changed: parsing
        // the address again each frame to find it cost more.
        if let Some(view) = self.active_view() {
            let view = view.read(cx);
            let url = view.url();
            return (url.starts_with("http://") || url.starts_with("https://")).then(|| view.page_host()).flatten();
        }
        let url = self.tabs.get(self.active)?.url(cx)?;
        Url::parse(&url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|url| url.host_str().map(Arc::from))
    }

    /// Keeps the display awake while the tab in front plays a video. Called
    /// when the tab in front changes (`activate`) and when a page reports a
    /// change, not as the window draws: a window on a workspace that isn't
    /// shown isn't drawn, and its tabs and videos change all the same.
    fn sync_keep_awake(&mut self, window: &Window, cx: &App) {
        let video = self.active_view().is_some_and(|view| view.read(cx).plays_video());
        self.keep_awake.set(video, window);
    }

    /// Opens a tab after the active one. `None` opens a blank tab with the
    /// smart search field focused.
    fn open_tab(&mut self, url: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let ix = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.insert_tab(ix);
        // Without one, the new tab page the settings choose, with the field
        // focused all the same, to type in.
        let page = match url {
            Some(url) => Some((url, false)),
            None => new_tab_page().map(|url| (url, true)),
        };
        if let Some((url, _)) = &page {
            self.create_view(ix, url, window, cx);
        }
        self.activate(ix, window, cx);
        if page.is_some_and(|(_, field)| field) {
            self.focus_address(window, cx);
        }
    }

    /// Opens `url` in a new tab after the active one, which stays in front:
    /// for a link right-clicked, Ctrl+clicked or middle-clicked. Links opened
    /// from the same page line up after the active tab in the order they
    /// were opened; from another page, they start a new line directly after
    /// it.
    fn open_link_tab(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let page = tab.url(cx).unwrap_or_default();
        let opener = (tab.id, page_of(&page));
        let mut ix = self.active + 1;
        while self.tabs.get(ix).is_some_and(|tab| tab.opener.as_ref() == Some(&opener)) {
            ix += 1;
        }
        self.insert_tab(ix);
        self.tabs[ix].opener = Some(opener);
        let view = self.create_view(ix, &url, window, cx);
        view.update(cx, |view, _| view.set_hidden(true));
        cx.notify();
    }

    /// Puts a new tab without a page at `ix`.
    fn insert_tab(&mut self, ix: usize) {
        self.next_tab_id += 1;
        self.tabs.insert(
            ix,
            Tab {
                id: self.next_tab_id,
                view: None,
                asleep: None,
                // Behind the tab in front until shown (`activate`).
                left: Some(Instant::now()),
                opener: None,
                visited: None,
                typed: false,
                fresh: true,
                _subscription: None,
            },
        );
    }

    /// Opens a copy of tab `ix` directly after it, at the page it shows, for
    /// a tab double-clicked. The active tab stays in front, as for a link
    /// right-clicked. The copy starts without the tab's back and forward
    /// history, which CEF can't copy. A tab without a page has nothing to copy.
    fn duplicate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self
            .tabs
            .get(ix)
            .and_then(|tab| tab.url(cx))
            .filter(|url| !url.is_empty())
        else {
            return;
        };
        let at = ix + 1;
        self.insert_tab(at);
        if at <= self.active {
            self.active += 1;
        }
        // Widths kept for closing tabs under the pointer would leave the
        // copy no room.
        self.frozen_widths = None;
        let view = self.create_view(at, &url, window, cx);
        view.update(cx, |view, _| view.set_hidden(true));
        cx.notify();
    }

    /// Handles a right-click in the page: a link opens in a new tab right
    /// away. Otherwise a menu (brwsr's own, not Chromium's) has the editing
    /// commands a text field allows, or Copy for selected text elsewhere, a
    /// search for selected text, and last Inspect, as Chrome's has (not in
    /// DevTools itself).
    fn on_right_click(
        &mut self,
        view: &Entity<WebView>,
        click: &RightClick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(link) = &click.link {
            self.open_link_tab(link.clone(), window, cx);
            return;
        }
        let search = click.selection.split_whitespace().collect::<Vec<_>>().join(" ");
        let commands: Vec<_> = match click.editing {
            Some(editing) => [
                EditCommand::Undo,
                EditCommand::Redo,
                EditCommand::Cut,
                EditCommand::Copy,
                EditCommand::Paste,
                EditCommand::SelectAll,
            ]
            .into_iter()
            .filter(|&command| editing.can(command))
            .collect(),
            None if !search.is_empty() => vec![EditCommand::Copy],
            None => Vec::new(),
        };
        let inspect = !view.read(cx).is_dev_tools();
        if commands.is_empty() && search.is_empty() && !inspect {
            return;
        }
        let this = cx.entity().downgrade();
        let inspected = (this.clone(), view.clone(), click.page_at);
        let menu = cx.new(|cx| {
            let mut menu = ContextMenu::new(cx);
            for command in commands {
                let click = click.clone();
                menu = menu.item(command.label(), move |_, _| {
                    click.run(command);
                });
            }
            if !search.is_empty() {
                let label = format!(
                    "Search {} for “{}”",
                    Searcher::current().engine().name,
                    ellipsize(&search, SEARCH_LABEL_CHARS)
                );
                menu = menu.item(label, move |window, cx| {
                    let url = search_url(&search);
                    let _ = this.update(cx, |this, cx| this.open_tab(Some(url), window, cx));
                });
            }
            if inspect {
                let (this, view, at) = inspected;
                menu = menu.item("Inspect", move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.inspect(&view, Some(at), window, cx));
                });
            }
            menu
        });
        menu.focus_handle(cx).focus(window, cx);
        let page = view.read(cx).focus_handle();
        let dismissed = cx.subscribe_in(&menu, window, move |this, menu, _: &DismissEvent, window, cx| {
            // The page gets the keyboard back, unless the menu's command
            // moved it on (to a new tab).
            if menu.focus_handle(cx).is_focused(window) {
                window.focus(&page, cx);
            }
            this.context_menu = None;
            cx.notify();
        });
        self.context_menu = Some(ShownMenu {
            position: click.position,
            menu,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    fn create_view(
        &mut self,
        ix: usize,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<WebView> {
        let view = cx.new(|cx| WebView::new(url, window, cx));
        self.attach_view(ix, view, window, cx)
    }

    /// Makes `view` tab `ix`'s page.
    fn attach_view(
        &mut self,
        ix: usize,
        view: Entity<WebView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<WebView> {
        let tab = &mut self.tabs[ix];
        tab._subscription = Some(cx.subscribe_in(&view, window, Self::on_webview_event));
        tab.view = Some(view.clone());
        view
    }

    /// Developer tools, as Chrome's keys have it: the active page's DevTools
    /// open in a tab after its, or close where they're open, as they do
    /// from their own tab.
    fn toggle_dev_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_view().cloned() else { return };
        if view.read(cx).is_dev_tools() {
            self.close_tab(self.active, window, cx);
        } else if view.read(cx).has_dev_tools() {
            // Their tab closes as their browser does.
            view.read(cx).close_dev_tools();
        } else {
            self.inspect(&view, None, window, cx);
        }
    }

    /// Opens `view`'s page's DevTools, inspecting the element at `at` (DIPs
    /// in the page) if given: in a new tab after the active one, or in
    /// theirs, brought to the front, where they're open.
    fn inspect(&mut self, view: &Entity<WebView>, at: Option<(i32, i32)>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = view.update(cx, |view, _| view.show_dev_tools(at)) {
            self.open_popup(state, window, cx);
            return;
        }
        let Some(state) = view.read(cx).dev_tools() else { return };
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| tab.view.as_ref().is_some_and(|tab| tab.read(cx).is_state(&state)))
        {
            self.activate(ix, window, cx);
            cx.notify();
        }
    }

    /// Opens a window a page opened in a tab after the active one, as
    /// `open_tab` does, with the browser CEF made for it (see
    /// `client::State::popups`). When it closes itself, as a sign-in
    /// window does, the tab to its left, the page's, comes back.
    fn open_popup(&mut self, popup: SharedState, window: &mut Window, cx: &mut Context<Self>) {
        let ix = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.insert_tab(ix);
        let view = cx.new(|cx| WebView::adopt(popup, window, cx));
        self.attach_view(ix, view, window, cx);
        self.activate(ix, window, cx);
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        // A page in its fullscreen leaves it for another tab, as in Chrome.
        if ix != self.active
            && self.page_fullscreen.is_some()
            && let Some(view) = self.active_view()
        {
            view.read(cx).exit_fullscreen();
        }
        // A sleeping tab wakes: its page loads again.
        if self.tabs[ix].view.is_none()
            && let Some(asleep) = self.tabs[ix].asleep.take()
        {
            self.create_view(ix, &asleep.url, window, cx);
        }
        let now = Instant::now();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if let Some(view) = &tab.view {
                view.update(cx, |view, _| view.set_hidden(i != ix));
            }
            tab.left = if i == ix { None } else { tab.left.or(Some(now)) };
        }
        self.active = ix;
        self.sync_keep_awake(window, cx);
        self.hiding.show();
        // A tab with a page gives the page focus, as if clicked; a new tab
        // waits in the field for something to search or open.
        match &self.tabs[ix].view {
            Some(view) => {
                self.editing = false;
                window.focus(&view.read(cx).focus_handle(), cx);
                self.sync_address(window, cx);
                cx.notify();
            }
            None => self.focus_address(window, cx),
        }
    }

    /// Focuses the smart search field with the URL selected, to type over,
    /// and the sites visited most under it: here, as the field's own `Focus`
    /// event didn't come when it was focused this way, in testing.
    fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = false;
        if self.hiding.show() {
            cx.notify();
        }
        // The field may be scrolled out of sight.
        self.revealed = None;
        self.address.update(cx, |state, cx| state.focus(window, cx));
        self.sync_address(window, cx);
        self.address
            .update(cx, |state, cx| state.select_all(window, cx));
        self.show_most_visited(cx);
    }

    /// A click on the active tab's grab area. While the field isn't focused,
    /// it focuses it like activating the tab. While it is, editing starts:
    /// the grab area goes away, and the click goes on to the field (once it
    /// has been drawn without the grab area) to place the caret.
    fn click_address(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.address_focused(window, cx) {
            self.focus_address(window, cx);
            return;
        }
        self.editing = true;
        self.grab_hovered = false;
        cx.notify();
        let (position, modifiers) = (event.position(), event.modifiers());
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers,
                        click_count: 1,
                    }),
                    cx,
                );
            });
        });
    }

    /// Moves the tab at `from` to `to`; the active tab stays active.
    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.tabs[self.active].id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self
            .tabs
            .iter()
            .position(|tab| tab.id == active)
            .unwrap_or(0);
        cx.notify();
    }

    /// While a tab is dragged over the tab at `ix`: moves it there once the
    /// pointer passes the middle of that tab, so that tabs of different
    /// widths don't swap back and forth.
    fn drag_over_tab(
        &mut self,
        ix: usize,
        event: &DragMoveEvent<DraggedTab>,
        cx: &mut Context<Self>,
    ) {
        let (bounds, x) = (event.bounds, event.event.position.x);
        if x < bounds.left() || x >= bounds.right() {
            return;
        }
        let id = event.drag(cx).id;
        let Some(from) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let middle = bounds.left() + bounds.size.width / 2.;
        if (ix > from && x > middle) || (ix < from && x < middle) {
            self.move_tab(from, ix, cx);
        }
    }

    /// What tab `ix` shows before its title (see `TabIcon`).
    fn tab_icon(&self, ix: usize, cx: &App) -> TabIcon {
        // A sleeping tab: its site's favicon, as kept for suggestions.
        if let (None, Some(asleep)) = (&self.tabs[ix].view, &self.tabs[ix].asleep) {
            return Url::parse(&asleep.url)
                .ok()
                .and_then(|url| url.host_str().and_then(|host| favicons::lock().get(host)))
                .map_or(TabIcon::None, TabIcon::Favicon);
        }
        let Some(view) = self.tabs[ix].view.as_ref().map(|view| view.read(cx)) else {
            return TabIcon::None;
        };
        let url = view.url();
        let page = [
            (pages::SETTINGS_URL, Icon::Settings),
            (pages::DOWNLOADS_URL, Icon::Downloads),
            (pages::HISTORY_URL, Icon::History),
            (pages::BOOKMARKS_URL, Icon::Bookmarks),
        ]
        .into_iter()
        .find(|(page, _)| url.starts_with(page));
        match (page, view.favicon()) {
            (Some((_, glyph)), _) => TabIcon::Button(glyph),
            (None, Some(favicon)) => TabIcon::Favicon(favicon),
            (None, None) => TabIcon::None,
        }
    }

    /// The marks inactive tab `ix` shows beside its icon, in order: a
    /// speaker while its page plays sound, and an asterisk while it's new
    /// (opened, and not yet in front).
    fn tab_marks(&self, ix: usize, cx: &App) -> Vec<Icon> {
        if ix == self.active {
            return Vec::new();
        }
        let tab = &self.tabs[ix];
        let audible = tab.view.as_ref().is_some_and(|view| view.read(cx).is_audible());
        [(audible, Icon::Sound), (tab.fresh, Icon::Fresh)]
            .into_iter()
            .filter_map(|(shown, mark)| shown.then_some(mark))
            .collect()
    }

    fn dragged_tab(&self, ix: usize, look: &Look, cx: &App) -> DraggedTab {
        let tab = &self.tabs[ix];
        DraggedTab {
            id: tab.id,
            icon: self.tab_icon(ix, cx),
            marks: self.tab_marks(ix, cx),
            title: tab.title(cx).into(),
            look: look.clone(),
            shift: px(0.),
        }
    }

    /// Closes tab `ix`, as Chromium does. If it was in front, the next
    /// tab to its right comes to the front, or the one to its left if
    /// it was the last. Another tab closing leaves the tab in front
    /// (and the user's focus in it or the field) untouched; only its
    /// place in the strip moves.
    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let was_active = ix == self.active;
        self.remove_tab(ix, cx);
        if self.tabs.is_empty() {
            // Like Safari: closing the last tab closes the window.
            window.remove_window();
            return;
        }
        if was_active {
            let active = ix.min(self.tabs.len() - 1);
            self.activate(active, window, cx);
        } else {
            if ix < self.active {
                self.active -= 1;
            }
            cx.notify();
        }
    }

    /// The right button pressed on tab `ix`. Held for `HOLD_TO_CLOSE_RIGHT`,
    /// it closes the tabs to its right, and its release then closes
    /// nothing more (see `held_right`).
    fn hold_right(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.tabs.get(ix).map(|tab| tab.id) else {
            return;
        };
        let at = Instant::now();
        self.right_hold = Some(RightHold { at, fired: false });
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOLD_TO_CLOSE_RIGHT).await;
            this.update_in(cx, |this, window, cx| {
                let Some(hold) = this.right_hold.as_mut().filter(|hold| hold.at == at) else {
                    return;
                };
                hold.fired = true;
                if let Some(keep) = this.tabs.iter().position(|tab| tab.id == id) {
                    this.close_tabs_to_right(keep, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The right button released, anywhere, seen before the click it ends:
    /// a hold that hasn't closed the tabs to the right yet won't. One
    /// that has is kept for that click (`held_right`), if there is one.
    fn release_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hold) = &self.right_hold else {
            return;
        };
        if !hold.fired {
            self.right_hold = None;
            return;
        }
        let at = hold.at;
        cx.defer_in(window, move |this, _, _| {
            if this.right_hold.as_ref().is_some_and(|hold| hold.at == at) {
                this.right_hold = None;
            }
        });
    }

    /// Whether the right click being handled ends a hold that closed the
    /// tabs to the right, and so does nothing more.
    fn held_right(&mut self) -> bool {
        self.right_hold.take().is_some_and(|hold| hold.fired)
    }

    /// A tab right-clicked closes, unless the button was held long enough
    /// to close the tabs to its right instead.
    fn right_click_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.held_right() {
            return;
        }
        self.freeze_tab_widths();
        self.close_tab(ix, window, cx);
    }

    /// Notes a click on tab `ix` that a second could make a double-click.
    fn first_click(&mut self, ix: usize) {
        self.first_click = self.tabs.get(ix).map(|tab| (tab.id, Instant::now()));
    }

    /// A double-click's second click, anywhere on the tabs: the tab the
    /// first landed on is copied, after it, and the page takes the focus
    /// back from the field the first click focused. The tab may have moved
    /// from under the pointer since, as a tab made active widens, so the
    /// second click doesn't say which. Returns whether it was such a click.
    fn double_click(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if event.click_count() != 2 {
            return false;
        }
        let Some((id, at)) = self.first_click.take() else {
            return false;
        };
        let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        if at.elapsed() > DOUBLE_CLICK {
            return false;
        }
        self.duplicate_tab(ix, window, cx);
        if let Some(view) = self.active_view() {
            let page = view.read(cx).focus_handle();
            window.focus(&page, cx);
        }
        true
    }

    /// Closes every tab to the right of `keep`: for the right button
    /// held on a tab. If the tab in front was among them, `keep` comes
    /// to the front; another tab in front stays in front. Ctrl+Shift+T
    /// reopens the closed tabs one by one, each where it was.
    fn close_tabs_to_right(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        if keep + 1 >= self.tabs.len() {
            return;
        }
        let active_closed = self.active > keep;
        // From the end, so that reopening them in turn puts each back
        // in its place.
        for ix in (keep + 1..self.tabs.len()).rev() {
            self.remove_tab(ix, cx);
        }
        // The kept tab takes the room at once rather than keeping its
        // width under the pointer.
        self.frozen_widths = None;
        if active_closed {
            self.activate(keep, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Closes every tab but `keep`, which becomes the active tab: for a
    /// tab's close button right-clicked. Ctrl+Shift+T
    /// reopens them one by one, each where it was.
    fn close_other_tabs(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        if keep >= self.tabs.len() || self.tabs.len() == 1 {
            return;
        }
        // From the end, so that reopening them in turn puts each back in its
        // place.
        for ix in (0..self.tabs.len()).rev() {
            if ix != keep {
                self.remove_tab(ix, cx);
            }
        }
        // The kept tab takes the room at once rather than keeping its width
        // under the pointer.
        self.frozen_widths = None;
        self.active = 0;
        self.activate(0, window, cx);
    }

    /// Takes tab `ix` out of the strip, its space shrinking away, and keeps
    /// its page to reopen.
    fn remove_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        let tab = self.tabs.remove(ix);
        self.hovered_tab = None;
        let now = Instant::now();
        if let Some(width) = self.tab_widths.current(tab.id, now) {
            let before = self.tabs.get(ix).map(|tab| tab.id);
            self.tab_widths.closed(tab.id, width + TAB_GAP, before, now);
        }
        if let Some(url) = tab.url(cx).filter(|url| !url.is_empty() && !crate::client::is_dev_tools(url)) {
            if self.closed.len() == CLOSED_TABS_KEPT {
                self.closed.remove(0);
            }
            self.closed.push((ix, url));
        }
    }

    /// Scrolls the tabs, when more than fit, by the wheel or a touchpad.
    /// A vertical wheel moves them sideways, a notch by a tab.
    fn scroll_tabs(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if self.scroll_limit <= 0. {
            return;
        }
        let larger = |x: f32, y: f32| if x.abs() > y.abs() { x } else { y };
        let (delta, ease) = match event.delta {
            ScrollDelta::Pixels(delta) => (larger(delta.x / px(1.), delta.y / px(1.)), false),
            // GPUI counts a notch as 3 lines.
            ScrollDelta::Lines(lines) => {
                let pitch = self.frozen_widths.unwrap_or(self.tab_target).inactive + TAB_GAP;
                (larger(lines.x, lines.y) / 3. * pitch, !cx.reduce_motion())
            }
        };
        if delta == 0. {
            return;
        }
        // Down (or the content pushed left) shows the tabs further right.
        self.tab_scroll.by(-delta, ease, self.scroll_limit, Instant::now());
        cx.stop_propagation();
        cx.notify();
    }

    /// Keeps the tabs' widths until the pointer leaves them, so closing one
    /// with the pointer brings the next one's close button under it.
    fn freeze_tab_widths(&mut self) {
        self.frozen_widths.get_or_insert(self.tab_target);
    }

    /// Opens the tab closed last again, where it was, at the page it showed;
    /// with none, the tabs open when brwsr last closed.
    fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, url)) = self.closed.pop() else {
            if let Some(session) = self.last_session.take() {
                self.restore_session(&session, window, cx);
            }
            return;
        };
        let ix = ix.min(self.tabs.len());
        self.insert_tab(ix);
        self.create_view(ix, &url, window, cx);
        self.activate(ix, window, cx);
    }

    /// Shows one of the browser's pages (`pages.rs`): in the tab that has it
    /// already, reloaded, or else in a new tab.
    fn show_page(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let showing = self.tabs.iter().position(|tab| tab.url(cx).is_some_and(|shown| shown.starts_with(url)));
        match showing {
            Some(ix) => {
                if let Some(view) = &self.tabs[ix].view {
                    view.read(cx).reload();
                }
                self.activate(ix, window, cx);
            }
            None => self.open_tab(Some(url.to_string()), window, cx),
        }
    }

    /// Records the page `view` shows in history: a visit when it's a new
    /// one, else its title, which comes in after the address. Not in
    /// incognito.
    fn record_visit(&mut self, view: &Entity<WebView>, cx: &App) {
        // Incognito keeps no history (see incognito.rs).
        if crate::incognito::on() {
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.view.as_ref() == Some(view)) else {
            return;
        };
        let (url, title) = {
            let view = view.read(cx);
            (view.url(), view.title())
        };
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return;
        }
        let mut library = library::lock();
        if tab.visited.as_deref() == Some(&*url) {
            library.retitle(&url, &title);
        } else {
            // The title may still be the last page's; it's updated when the
            // new one's comes.
            library.visit(&url, if title.as_str() == &*url { "" } else { &title }, tab.typed);
            tab.visited = Some(url);
            tab.typed = false;
        }
    }

    fn navigate(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let view = match &tab.view {
            Some(view) => {
                view.read(cx).load_url(&url);
                view.clone()
            }
            None => self.create_view(self.active, &url, window, cx),
        };
        // Typing goes to the page from here on.
        window.focus(&view.read(cx).focus_handle(), cx);
        self.sync_address(window, cx);
        cx.notify();
    }

    fn with_active_view(&self, cx: &App, f: impl FnOnce(&WebView)) {
        if let Some(view) = self.active_view() {
            f(view.read(cx));
        }
    }

    fn address_focused(&self, window: &Window, cx: &App) -> bool {
        self.address.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Shows the active tab's title in the smart search field, or its URL
    /// while focused, and the title as the window title. Returns whether the
    /// field's text changed (which leaves the caret at its end).
    fn sync_address(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = match self.active_view() {
            // Without tracking parameters, so it copies without them.
            Some(view) if self.address_focused(window, cx) => {
                let url = view.read(cx).url();
                if settings::lock().is_on(Toggle::CleanLinks) { crate::privacy::clean_url(&url) } else { url.to_string() }
            }
            Some(_) => self.tabs[self.active].title(cx),
            None => String::new(),
        };
        self.sync_window_title(window, cx);
        if *self.address.read(cx).value() == *text {
            return false;
        }
        self.address_text = text.clone();
        self.address
            .update(cx, |state, cx| state.set_value(text, window, cx));
        true
    }

    /// The active tab's page, if it can be bookmarked: brwsr's own pages
    /// (history, bookmarks, downloads, settings) have their buttons, and
    /// can't.
    fn bookmarkable_url(&self, cx: &App) -> Option<Arc<str>> {
        let own = format!("{}://", pages::SCHEME);
        self.active_view()
            .map(|view| view.read(cx).url())
            .filter(|url| !url.is_empty() && !url.starts_with(&own))
    }

    fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.bookmarkable_url(cx) {
            let title = self.active_view().map(|view| view.read(cx).title()).unwrap_or_default();
            library::lock().toggle_bookmark(&url, &title);
        }
        cx.notify();
    }

    fn sync_window_title(&self, window: &mut Window, cx: &App) {
        let title = self.tabs.get(self.active).map(|tab| tab.title(cx));
        window.set_window_title(title.as_deref().unwrap_or("Browser"));
    }

    fn on_address_event(
        &mut self,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { secondary, .. } => {
                let text = state.read(cx).value().to_string();
                if text.trim().is_empty() {
                    return;
                }
                if *secondary {
                    // What was typed, without the inline completion.
                    let typed = if self.omnibox.typed.is_empty() { &text } else { &self.omnibox.typed };
                    self.go(suggest::to_com_url(typed), false, window, cx);
                } else if let Some(ix) =
                    self.omnibox.selected.filter(|_| self.suggestions_shown(window, cx))
                {
                    self.open_suggestion(ix, false, window, cx);
                } else {
                    self.go(to_url(&text), false, window, cx);
                }
            }
            InputEvent::Focus => {
                if !self.editing {
                    self.sync_address(window, cx);
                    state.update(cx, |state, cx| state.select_all(window, cx));
                    self.show_most_visited(cx);
                }
                cx.notify();
            }
            InputEvent::Blur => {
                self.editing = false;
                self.omnibox = Omnibox::default();
                self.sync_address(window, cx);
                cx.notify();
            }
            InputEvent::Change => {
                // Typing starts editing (setting the text doesn't).
                if !self.editing && *state.read(cx).value() != *self.address_text {
                    self.editing = true;
                    self.grab_hovered = false;
                    cx.notify();
                }
                if self.editing {
                    self.suggest(window, cx);
                }
            }
        }
    }

    /// Suggests for the field's text, completing it inline unless the text
    /// was just deleted from or the cursor isn't at its end.
    fn suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.address.read(cx);
        let text = state.value().to_string();
        if text.trim().is_empty() {
            self.show_most_visited(cx);
            return;
        }
        let selection = state.selected_range();
        let complete = selection.is_empty()
            && selection.end == text.len()
            && !state.is_composing()
            && !std::mem::take(&mut self.omnibox.deleting);
        // Prepared history, reused across keystrokes until history or
        // the engines change (see suggest::cached): the library lock
        // is held only to take it, not to suggest from it.
        let searcher = Searcher::current_arc();
        let (prepared, now) = {
            let library = library::lock();
            (suggest::cached(&library, &searcher), library::now())
        };
        let suggestions = suggest::suggest_prepared(&text, complete, &prepared, now, &searcher);
        let completion = suggestions.completion.clone();
        self.omnibox = Omnibox {
            typed: text.clone(),
            suggestions,
            selected: Some(0),
            ..Omnibox::default()
        };
        if !completion.is_empty() {
            let full = format!("{text}{completion}");
            self.address.update(cx, |state, cx| {
                state.set_value(full.clone(), window, cx);
                state.set_selected_range(text.len()..full.len(), cx);
            });
        }
        cx.notify();
    }

    /// The sites visited most, while nothing is typed in the field: none
    /// selected, so Enter still opens what the field shows.
    fn show_most_visited(&mut self, cx: &mut Context<Self>) {
        let searcher = Searcher::current_arc();
        let (prepared, now) = {
            let library = library::lock();
            (suggest::cached(&library, &searcher), library::now())
        };
        let rows = suggest::most_visited_prepared(&prepared, now);
        self.omnibox = Omnibox {
            suggestions: Suggestions {
                rows,
                completion: String::new(),
            },
            most_visited: true,
            ..Omnibox::default()
        };
        cx.notify();
    }

    fn suggestions_shown(&self, window: &Window, cx: &App) -> bool {
        !self.omnibox.suggestions.rows.is_empty() && self.address_focused(window, cx)
    }

    /// Selects suggestion `ix`, which the field then shows: what was typed
    /// and its completion for the first, the suggestion's text for others.
    fn select_suggestion(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.omnibox.suggestions.rows.get(ix) else {
            return;
        };
        self.omnibox.selected = Some(ix);
        let (text, selection) = if ix == 0 && !self.omnibox.most_visited {
            let typed = &self.omnibox.typed;
            let full = format!("{typed}{}", self.omnibox.suggestions.completion);
            (full.clone(), typed.len()..full.len())
        } else {
            (row.fill.clone(), row.fill.len()..row.fill.len())
        };
        self.address.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_selected_range(selection, cx);
        });
        cx.notify();
    }

    /// Up from the first of the sites visited most, or Escape on one: none
    /// selected, and the field shows again what it did.
    fn deselect_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.omnibox.selected = None;
        if self.editing {
            self.address.update(cx, |state, cx| state.set_value("", window, cx));
        } else {
            self.sync_address(window, cx);
            self.address.update(cx, |state, cx| state.select_all(window, cx));
        }
        cx.notify();
    }

    /// Up, or Shift+Tab: the row before, or none above the sites visited
    /// most.
    fn select_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.omnibox.selected {
            Some(0) | None if self.omnibox.most_visited => self.deselect_suggestion(window, cx),
            Some(ix) => self.select_suggestion(ix.saturating_sub(1), window, cx),
            None => {}
        }
    }

    fn open_suggestion(&mut self, ix: usize, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.omnibox.suggestions.rows.get(ix) {
            let url = row.url.clone();
            self.go(url, new_tab, window, cx);
        }
    }

    /// Goes to `url` from the smart search field, in the active tab or a
    /// new one: a typed visit, for history.
    fn go(&mut self, url: String, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.omnibox = Omnibox::default();
        if new_tab {
            self.editing = false;
            self.sync_address(window, cx);
            self.open_tab(Some(url), window, cx);
        } else {
            self.navigate(url, window, cx);
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.typed = true;
        }
    }

    /// Shift+Delete: removes the selected suggestion's pages from history.
    fn remove_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(selected) = self.omnibox.selected else {
            return false;
        };
        let Some(row) = self.omnibox.suggestions.rows.get(selected) else {
            return false;
        };
        if row.removes.is_empty() {
            return false;
        }
        let completing = !self.omnibox.suggestions.completion.is_empty();
        let typed = self.omnibox.typed.clone();
        let most_visited = self.omnibox.most_visited;
        let searcher = Searcher::current_arc();
        let (prepared, now) = {
            let mut library = library::lock();
            library.remove_history(&row.removes);
            let now = library::now();
            (suggest::cached(&library, &searcher), now)
        };
        let suggestions = if most_visited {
            Suggestions {
                rows: suggest::most_visited_prepared(&prepared, now),
                completion: String::new(),
            }
        } else {
            suggest::suggest_prepared(&typed, completing, &prepared, now, &searcher)
        };
        let rows = suggestions.rows.len();
        self.omnibox.suggestions = suggestions;
        if rows == 0 && most_visited {
            self.deselect_suggestion(window, cx);
        } else {
            self.select_suggestion(selected.min(rows.saturating_sub(1)), window, cx);
        }
        true
    }

    /// A press outside the active tab while its field has focus: once the
    /// press has been handled, the field gives up the focus, to the page or,
    /// on a new tab, to nothing. Not for a press on the suggestions (they
    /// call off `outside_press`), nor one that moved the focus itself, as
    /// to a page or a new tab's field.
    fn press_outside_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.tabs.get(self.active).map(|tab| tab.id) else {
            return;
        };
        if !self.address_focused(window, cx) {
            return;
        }
        self.outside_press = Some(id);
        cx.defer_in(window, move |this, window, cx| {
            if this.outside_press.take() != Some(id)
                || this.tabs.get(this.active).is_none_or(|tab| tab.id != id)
                || !this.address_focused(window, cx)
            {
                return;
            }
            match this.active_view() {
                Some(view) => {
                    let page = view.read(cx).focus_handle();
                    window.focus(&page, cx);
                }
                None => window.blur(cx),
            }
        });
    }

    /// Escape while editing: back to the page's address, all selected.
    /// The sites visited most show again, as when the field took focus.
    fn revert_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = false;
        self.sync_address(window, cx);
        self.address.update(cx, |state, cx| state.select_all(window, cx));
        self.show_most_visited(cx);
    }


    /// Keys for the smart search field's suggestions, ahead of the field's
    /// own: Up and Down (or Tab and Shift+Tab) select, Escape goes back to
    /// what was typed, then to the page's address, Shift+Delete removes a
    /// suggestion from history and Alt+Enter opens one in a new tab. The
    /// same for the sites visited most, where Escape first takes the
    /// selection away.
    fn intercept_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The settings page takes a shortcut's new keys: they go to it
        // alone (Chromium gets them from the compositor), not to the
        // shortcuts they'd run.
        if let Some(browser) = crate::keys::recording()
            && self.active_view().is_some_and(|view| {
                let view = view.read(cx);
                view.browser_id() == Some(browser) && view.url().starts_with(pages::SETTINGS_URL)
            })
        {
            cx.stop_propagation();
            return;
        }
        if !self.address_focused(window, cx) {
            return;
        }
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let modifiers = &keystroke.modifiers;
        let only = |shift: bool, alt: bool| {
            modifiers.shift == shift
                && modifiers.alt == alt
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.function
        };
        self.omnibox.deleting = !modifiers.alt
            && !modifiers.platform
            && (matches!(key, "backspace" | "delete") || (modifiers.control && key == "x"));
        let most_visited = self.omnibox.most_visited;
        if !self.editing && !most_visited {
            return;
        }
        let shown = self.suggestions_shown(window, cx);
        let rows = self.omnibox.suggestions.rows.len();
        let selected = self.omnibox.selected;
        let next = selected.map_or(0, |ix| (ix + 1).min(rows.saturating_sub(1)));
        match key {
            "down" | "tab" if shown && only(false, false) => self.select_suggestion(next, window, cx),
            "up" if shown && only(false, false) => self.select_previous(window, cx),
            "tab" if shown && only(true, false) => self.select_previous(window, cx),
            "escape" if only(false, false) => {
                if shown && most_visited && selected.is_some() {
                    self.deselect_suggestion(window, cx)
                } else if shown && !most_visited && selected.is_some_and(|ix| ix > 0) {
                    self.select_suggestion(0, window, cx)
                } else if self.editing {
                    self.revert_address(window, cx)
                } else {
                    // The field's own Escape: back to the page.
                    return;
                }
            }
            "delete" if shown && only(true, false) => {
                if !self.remove_suggestion(window, cx) {
                    return;
                }
            }
            "enter" if shown && only(false, true) => match selected {
                Some(ix) => self.open_suggestion(ix, true, window, cx),
                None => return,
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The suggestions under the active tab, while the field is edited.
    /// Shown above the page by `overlay`.
    fn render_suggestions(
        &mut self,
        overlay: Overlay,
        toolbar: Overlay,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.suggestions_shown(window, cx) {
            return None;
        }
        let look = cx.global::<Look>().clone();
        let tab = self.active_tab_bounds.get();
        let favicons: Vec<_> = {
            let mut favicons = favicons::lock();
            let rows = &self.omnibox.suggestions.rows;
            rows.iter()
                .map(|row| {
                    let url = url::Url::parse(&row.url).ok()?;
                    favicons.get(url.host_str()?)
                })
                .collect()
        };
        let rows = self.omnibox.suggestions.rows.iter().zip(favicons).enumerate();
        let rows = rows.map(|(ix, (row, favicon))| {
            let selected = Some(ix) == self.omnibox.selected;
            let row_group = SharedString::from(format!("suggestion-{ix}"));
            let title_color = if selected {
                TitleColor::plain(look.text_strong)
            } else {
                TitleColor::hovered(look.text, row_group.clone(), look.text_strong)
            };
            let icon_slot = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(toolbar::TAB_ICON))
                .child(match (row.kind, favicon) {
                    (Kind::Search, _) => KitIcon::new(IconName::Search)
                        .size(px(toolbar::FAVICON))
                        .text_color(look.text)
                        .into_any_element(),
                    (Kind::PastSearch, _) => icon(Icon::History, toolbar::FAVICON)
                        .text_color(look.text)
                        .into_any_element(),
                    (_, Some(favicon)) => img(favicon)
                        .size(px(toolbar::FAVICON))
                        .into_any_element(),
                    // As big as on a tab.
                    (_, None) => title_color
                        .paint(icon(Icon::NoFavicon, toolbar::TAB_ICON))
                        .into_any_element(),
                });
            let text = StyledText::new(row.text.clone())
                .with_highlights(bold_styles(&row.bold, 0..row.text.len()));
            div()
                .id(("suggestion", ix))
                .group(row_group)
                .flex()
                .items_center()
                .gap(px(TAB_PADDING))
                .h(px(TAB_HEIGHT))
                .px(px(TAB_PADDING))
                .rounded(px(SUGGESTION_RADIUS))
                .cursor_pointer()
                // Highlighted as the context menu's rows are (`menu.rs`), the
                // row chosen with the keys as if hovered.
                .when(selected, |this| this.bg(look.pill).text_color(look.text_strong))
                .when(!selected, |this| {
                    let (hover, strong) = (look.pill, look.text_strong);
                    this.hover(move |style| style.bg(hover).text_color(strong))
                })
                // On press: the field keeps the keyboard until then.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let new_tab = event.modifiers.control || event.modifiers.alt;
                        this.open_suggestion(ix, new_tab, window, cx);
                    }),
                )
                .child(icon_slot)
                .child(div().flex_1().min_w_0().truncate().child(text))
                // A keyword's search names its engine.
                .when_some(row.engine.clone(), |this, engine| {
                    this.child(div().flex_none().text_color(look.disabled).child(format!("Search {engine}")))
                })
                .into_any_element()
        });
        let popup = div()
            .id("suggestions")
            .occlude()
            // Not a press outside the field (see `press_outside_address`).
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, _| {
                this.outside_press = None;
            }))
            .w(px(SUGGESTIONS_WIDTH))
            .flex()
            .flex_col()
            .p(px(TAB_INSET))
            .gap(px(toolbar::PILL_PADDING))
            .rounded(px(SUGGESTIONS_RADIUS))
            // As the context menu: on the toolbar's color, at elevation 3.
            .bg(look.bar)
            .shadow(toolbar::elevation_3())
            .font_family(look.font_family.clone())
            .text_size(toolbar::text_size(&look))
            .text_color(look.text)
            .children(rows);
        // Below the field, or above it with the toolbar at the bottom.
        let at_bottom = settings::lock().position() == Position::Bottom;
        let gap = px(2. * TAB_INSET);
        let (anchor, position) = if at_bottom {
            (Anchor::BottomLeft, point(tab.left(), tab.top() - gap))
        } else {
            (Anchor::TopLeft, point(tab.left(), tab.bottom() + gap))
        };
        Some(
            deferred(
                anchored()
                    .anchor(anchor)
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(lift(popup, overlay, MENU_SHADOW_REACH, toolbar)),
            )
            .into_any_element(),
        )
    }

    fn on_webview_event(
        &mut self,
        view: &Entity<WebView>,
        event: &WebViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WebViewEvent::Changed => {
                self.record_visit(view, cx);
                self.sync_keep_awake(window, cx);
                if self.active_view() == Some(view) {
                    // A new page shows a toolbar hidden while reading.
                    let url = view.read(cx).url();
                    if url != self.hiding_url {
                        self.hiding_url = url;
                        self.hiding.show();
                    }
                    // Shows a redirect or a new title, unless typed over or
                    // one of the sites visited most is picked.
                    if !self.editing && self.omnibox.selected.is_none() {
                        if self.sync_address(window, cx) && self.address_focused(window, cx) {
                            self.address
                                .update(cx, |state, cx| state.select_all(window, cx));
                        }
                    } else {
                        self.sync_window_title(window, cx);
                    }
                }
                cx.notify();
            }
            WebViewEvent::OpenTab(url) => {
                let url = url.clone();
                self.open_tab(Some(url), window, cx);
            }
            WebViewEvent::OpenPopup(popup) => self.open_popup(popup.clone(), window, cx),
            WebViewEvent::OpenLinkTab(url) => self.open_link_tab(url.clone(), window, cx),
            WebViewEvent::RightClick(click) => self.on_right_click(view, click, window, cx),
            WebViewEvent::Fullscreen(true) if self.active_view() == Some(view) => {
                self.page_fullscreen = Some(PageFullscreen {
                    window_was: window.is_fullscreen(),
                    window_is: window.is_fullscreen(),
                });
                if !window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                cx.notify();
            }
            // Another tab's page went fullscreen: it isn't shown, so it
            // leaves at once.
            WebViewEvent::Fullscreen(true) => view.read(cx).exit_fullscreen(),
            WebViewEvent::Fullscreen(false) => {
                if let Some(page) = self.page_fullscreen.take()
                    && !page.window_was
                    && window.is_fullscreen()
                {
                    window.toggle_fullscreen();
                }
                cx.notify();
            }
            // Only the edge the toolbar is at brings it back.
            WebViewEvent::Reading(reading) => {
                let hides = {
                    let settings = settings::lock();
                    settings.floats()
                        && settings.show() == Show::Hide
                        && !matches!(reading, crate::floating::Reading::Edge(edge) if *edge != settings.position())
                };
                if self.active_view() == Some(view) && hides && self.hiding.read(*reading) {
                    cx.notify();
                }
            }
            WebViewEvent::Focus => {
                if self.active_view() == Some(view) {
                    window.focus(&view.read(cx).focus_handle(), cx);
                }
            }
            // Not the last tab, though: that would close the window.
            WebViewEvent::Close => {
                if self.tabs.len() > 1
                    && let Some(ix) = self.tabs.iter().position(|tab| tab.view.as_ref() == Some(view))
                {
                    if let Some(view) = self.tabs[ix].view.take() {
                        view.update(cx, |view, _| view.set_hidden(true));
                        self.parked.push(view);
                    }
                    self.close_tab(ix, window, cx);
                }
            }
        }
    }

    /// What the floating toolbar shows while it's small until used, and how
    /// wide that makes it: the active tab's icon and site, centered.
    /// Pointing at it brings the full toolbar; a click focuses the smart
    /// search field.
    fn render_small(&self, look: &Look, window: &Window, cx: &App) -> (Div, f32) {
        let site = self.active_view().map_or_else(
            || "New Tab".to_string(),
            |view| {
                let url = view.read(cx).url();
                Url::parse(&url)
                    .ok()
                    .and_then(|url| url.host_str().map(|host| host.trim_start_matches("www.").to_string()))
                    .filter(|host| !host.is_empty())
                    .unwrap_or_else(|| self.tabs[self.active].title(cx))
            },
        );
        let icon = if self.tabs.is_empty() { TabIcon::None } else { self.tab_icon(self.active, cx) };
        let height = toolbar_height(true);
        let text_size = toolbar::text_size(look);
        let run = TextRun {
            len: site.len(),
            font: font(look.font_family.clone()),
            color: look.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text_width = (window.text_system().shape_line(site.clone().into(), text_size, &[run], None).width
            / px(1.))
            .ceil()
            .min(SMALL_SITE_WIDTH);
        let (start, end) = (height / 2. - toolbar::TAB_ICON / 2., height / 2.);
        let width = start + toolbar::TAB_ICON + toolbar::PILL_PADDING + text_width + end;
        let content = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(toolbar::PILL_PADDING))
            .font_family(look.font_family.clone())
            .text_size(text_size)
            .text_color(look.text)
            .child(icon.render(&TitleColor::plain(look.text)))
            .child(div().flex_none().w(px(text_width)).truncate().child(site));
        (content, width)
    }

    /// The pointer came over the floating toolbar, or left it: small until
    /// used, it grows or shrinks at once.
    fn hover_toolbar(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.toolbar_hovered != hovered {
            self.toolbar_hovered = hovered;
            cx.notify();
        }
    }

    /// Whether the active page is in its fullscreen, so the toolbar hides.
    /// Notices the window leaving fullscreen by other means (F11, the
    /// compositor), which ends the page's: call as the window renders.
    fn page_fullscreen(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(page) = &mut self.page_fullscreen else {
            return false;
        };
        if window.is_fullscreen() {
            page.window_is = true;
        } else if page.window_is {
            if let Some(view) = self.active_view() {
                view.read(cx).exit_fullscreen();
            }
            self.page_fullscreen = None;
            return false;
        }
        true
    }

    /// The active tab: its favicon and the smart search field. While the tab
    /// is hovered, a close button takes the favicon's place, as on inactive
    /// tabs, and a bookmark toggle shows over the end of the field. While the field has focus, a ring in the
    /// accent color goes around it; hovering only brightens its text. Until
    /// editing starts, a grab area over the field lets the tab
    /// be dragged (and hands clicks to the field, see `click_address`).
    fn render_active_tab(
        &mut self,
        width: f32,
        controls: f32,
        shown: Shown,
        look: &Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.address_focused(window, cx);
        let strong = focused || self.active_hovered || self.grab_hovered;
        let text = if strong { look.text_strong } else { look.text };
        let accent = look.accent;
        let url = self.bookmarkable_url(cx);
        let bookmarked = match &url {
            Some(url) => {
                let generation = library::lock().bookmarks_generation();
                match &self.bookmark_cache {
                    Some((seen_url, seen_generation, seen)) if Arc::ptr_eq(seen_url, url) && *seen_generation == generation => *seen,
                    _ => {
                        let found = library::lock().is_bookmarked(url);
                        self.bookmark_cache = Some((url.clone(), generation, found));
                        found
                    }
                }
            }
            None => false,
        };
        let bookmark = div()
            .id("bookmark")
            .group("bookmark")
            .flex_none()
            .size(px(toolbar::TAB_ICON))
            .child(
                icon(
                    if bookmarked {
                        Icon::BookmarkFilled
                    } else {
                        Icon::Bookmark
                    },
                    toolbar::TAB_ICON,
                )
                .text_color(if bookmarked { accent } else { text })
                .group_hover("bookmark", |style| style.text_color(accent)),
            )
            .cursor_pointer()
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if !this.double_click(event, window, cx) {
                    this.first_click = None;
                    this.toggle_bookmark(cx);
                }
            }));
        let active = self.active;
        // Unless it's being edited, the field's title is cut short with an
        // ellipsis, as inactive tabs' are: shown over the field, which keeps
        // the focus and the clicks.
        let title = (!focused)
            .then(|| self.address.read(cx).value().to_string())
            .filter(|title| !title.is_empty());
        // Shown while the tab is hovered (`controls` is their opacity), where
        // the settings show them. A new tab and brwsr's own pages have no
        // bookmark button, as they can't be bookmarked.
        let close_opacity = if shown.close_tab { controls } else { 0. };
        let bookmark_opacity = if shown.bookmark_tab && url.is_some() {
            controls
        } else {
            0.
        };
        let close = div()
            .id("close-active-tab")
            .group("close-active-tab")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .opacity(close_opacity)
            .cursor_pointer()
            .child(
                icon(Icon::Close, toolbar::TAB_ICON)
                    .text_color(text)
                    .group_hover("close-active-tab", |style| style.text_color(accent)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if !this.double_click(event, window, cx) {
                    this.first_click = None;
                    this.freeze_tab_widths();
                    this.close_tab(active, window, cx);
                }
            }))
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_right_click() {
                    cx.stop_propagation();
                    if !this.held_right() {
                        this.close_other_tabs(active, window, cx);
                    }
                }
            }));
        let ix = self.active;
        let grab = (!self.editing).then(|| {
            div()
                .id("grab-tab")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                // Keeps the pointer from the field underneath, and shows the
                // arrow as over inactive tabs, not the field's text cursor.
                .occlude()
                .cursor_default()
                // Hidden from the pointer, the tabs' pill gets no wheel here.
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                    this.scroll_tabs(event, cx)
                }))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.grab_hovered != *hovered {
                        this.grab_hovered = *hovered;
                        cx.notify();
                    }
                }))
                .on_drag(self.dragged_tab(ix, look, cx), |tab, offset, _, cx| {
                    cx.new(|_| tab.grabbed_at(offset))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if !this.double_click(event, window, cx) {
                        this.click_address(event, window, cx);
                        this.first_click(ix);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| this.hold_right(ix, window, cx)),
                )
                .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.is_right_click() {
                        cx.stop_propagation();
                        this.right_click_tab(ix, window, cx);
                    }
                }))
        });
        div()
            .id("active-tab")
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.press_outside_address(window, cx)
            }))
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .rounded(px(TAB_RADIUS))
            .bg(look.tab)
            .shadow(toolbar::elevation_1())
            .child({
                // Suggestions follow the tab: once it moved, the window
                // draws them again.
                let bounds = self.active_tab_bounds.clone();
                let suggesting = self.suggestions_shown(window, cx);
                canvas(
                    move |tab, window, _| {
                        if bounds.replace(tab) != tab && suggesting {
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            // The arrow, as over inactive tabs; the field shows a text
            // cursor once it's being edited.
            .cursor_default()
            // Escape leaves the field for the page, which puts the title back.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Some(view) = this.active_view()
                {
                    let page = view.read(cx).focus_handle();
                    window.focus(&page, cx);
                    cx.stop_propagation();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.active_hovered != *hovered {
                    this.active_hovered = *hovered;
                    cx.notify();
                }
            }))
            // Dragging from the tab's ends (the field has the grab area).
            .when(!self.editing, |this| {
                this.on_drag(self.dragged_tab(ix, look, cx), |tab, offset, _, cx| {
                    cx.new(|_| tab.grabbed_at(offset))
                })
            })
            .on_drag_move(cx.listener(move |this, event, _, cx| this.drag_over_tab(ix, event, cx)))
            // Its ends; the field has the grab area.
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !this.editing {
                    cx.stop_propagation();
                    if !this.double_click(event, window, cx) {
                        this.first_click(ix);
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    if !this.editing {
                        this.hold_right(ix, window, cx);
                    }
                }),
            )
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_right_click() && !this.editing {
                    cx.stop_propagation();
                    this.right_click_tab(ix, window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .size_full()
                    .px(px(TAB_PADDING))
                    .gap(px(TAB_PADDING))
                    // The close button crossfades with the favicon.
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .child(
                                self.tab_icon(ix, cx)
                                    .render(&TitleColor::plain(text))
                                    .opacity(1. - close_opacity),
                            )
                            .when(close_opacity > 0., |this| this.child(close)),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div().when(title.is_some(), |this| this.invisible()).child(
                                    Input::new(&self.address)
                                        .appearance(false)
                                        .px_0()
                                        .py_0()
                                        .text_size(toolbar::text_size(look))
                                        .text_color(text),
                                ),
                            )
                            .children(title.map(|title| {
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .text_size(toolbar::text_size(look))
                                    .text_color(text)
                                    .child(div().min_w_0().truncate().child(title))
                            }))
                            .children(grab),
                    )
            )
            // Over the end of the title while the tab is hovered: as tall as
            // the tab and rounded like its end, solid from a quarter of the
            // way in, so the text fades out underneath. Its icon is as far
            // from the tab's end as the favicon from its start.
            .when(bookmark_opacity > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .opacity(bookmark_opacity)
                        .flex()
                        .items_center()
                        .justify_center()
                        .h_full()
                        .w(px(2. * TAB_PADDING + toolbar::TAB_ICON))
                        .rounded_r(px(TAB_RADIUS))
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(look.tab.opacity(0.), 0.),
                            linear_color_stop(look.tab, 0.25),
                        ))
                        .child(bookmark),
                )
            })
            .when(focused, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-RING_WIDTH))
                        .bottom(px(-RING_WIDTH))
                        .left(px(-RING_WIDTH))
                        .right(px(-RING_WIDTH))
                        .rounded(px(TAB_RADIUS + RING_WIDTH))
                        .border(px(RING_WIDTH))
                        .border_color(accent),
                )
            })
            .into_any_element()
    }

    /// An inactive tab: its favicon and title, cut short with an ellipsis
    /// where it doesn't fit. While hovered, a close button takes the
    /// favicon's place. A narrow tab shows just its favicon, as a click
    /// there should switch to it, not close it (a middle click does).
    fn render_tab(
        &self,
        ix: usize,
        width: f32,
        close: f32,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.tabs[ix];
        let accent = look.accent;
        let (text, strong, hover) = (look.text, look.text_strong, tab_hover(look));
        let narrow = width < tab_widths::TITLED_MIN;
        let tab_group = SharedString::from(format!("tab-{ix}"));
        let title_color = TitleColor::hovered(text, tab_group.clone(), strong);
        // The marks stand out in colors of their own, until the tab is
        // hovered.
        let mark_color = MarkColors {
            fresh: TitleColor::hovered(accent, tab_group.clone(), strong),
            sound: TitleColor::hovered(look.sound, tab_group.clone(), strong),
        };
        let base = div()
            .id(("tab", ix))
            .group(tab_group)
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .rounded(px(TAB_RADIUS))
            .overflow_hidden()
            // The arrow; the hand only over its close button, as over
            // every button.
            .cursor_default()
            .text_color(text)
            .hover(move |style| style.bg(hover).text_color(strong))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let now = match (*hovered, this.hovered_tab) {
                    (true, _) => Some(ix),
                    (false, Some(was)) if was == ix => None,
                    (false, was) => was,
                };
                if now != this.hovered_tab {
                    this.hovered_tab = now;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if !this.double_click(event, window, cx) {
                    this.activate(ix, window, cx);
                    this.first_click(ix);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.hold_right(ix, window, cx)),
            )
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_right_click() {
                    cx.stop_propagation();
                    this.right_click_tab(ix, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.freeze_tab_widths();
                    this.close_tab(ix, window, cx)
                }),
            )
            .on_drag(self.dragged_tab(ix, look, cx), |tab, _, _, cx| {
                cx.new(|_| tab.clone())
            })
            .on_drag_move(cx.listener(move |this, event, _, cx| this.drag_over_tab(ix, event, cx)));
        let tab_icon = self.tab_icon(ix, cx);
        let marks = self.tab_marks(ix, cx);
        if narrow {
            // As many icons as there's room for, the marks before the
            // favicon, and the last of them first.
            let fits = |n: usize| {
                width >= n as f32 * toolbar::TAB_ICON + (n - 1) as f32 * MARK_GAP + TAB_PADDING
            };
            let shown = (1..=marks.len() + 1).rev().find(|&n| fits(n)).unwrap_or(1);
            return base
                .flex()
                .items_center()
                .justify_center()
                .child(if shown > marks.len() {
                    tab_icon.render_with_marks(&marks, &title_color, &mark_color)
                } else {
                    mark_row(&marks[marks.len() - shown..], &mark_color)
                })
                .into_any_element();
        }
        let close_group = SharedString::from(format!("close-tab-{ix}"));
        base.flex()
            .items_center()
            .pl(px(TAB_PADDING))
            .pr(px(TAB_PADDING + 5.))
            .gap(px(TAB_PADDING))
            .child(
                icon_row()
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            // Crossfading with the close button while hovered.
                            .child(tab_icon.render(&title_color).opacity(1. - close))
                            .when(close > 0., |this| {
                                this.child(
                                    div()
                                        .id(("close-tab", ix))
                                        .group(close_group.clone())
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .opacity(close)
                                        .cursor_pointer()
                                        .child(
                                            // The title's color while the tab
                                            // isn't hovered; the accent over
                                            // the button, as on the active tab.
                                            icon(Icon::Close, toolbar::TAB_ICON)
                                                .text_color(text)
                                                .group_hover(close_group, move |style| {
                                                    style.text_color(accent)
                                                }),
                                        )
                                        .on_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                if !this.double_click(event, window, cx) {
                                                    this.first_click = None;
                                                    this.freeze_tab_widths();
                                                    this.close_tab(ix, window, cx);
                                                }
                                            },
                                        ))
                                        .on_aux_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                if event.is_right_click() {
                                                    cx.stop_propagation();
                                                    if !this.held_right() {
                                                        this.close_other_tabs(ix, window, cx);
                                                    }
                                                }
                                            },
                                        )),
                                )
                            }),
                    )
                    .children(marks.iter().map(|&mark| mark_icon(mark, &mark_color))),
            )
            .child(div().min_w_0().truncate().child(tab.title(cx)))
            .into_any_element()
    }
}

/// What a tab shows before its title: its page's favicon, or a dotted circle
/// while it has none (or no page yet). brwsr's own pages (settings,
/// downloads, history, bookmarks) show their toolbar buttons' icons.
#[derive(Clone)]
enum TabIcon {
    Favicon(Arc<RenderImage>),
    Button(Icon),
    None,
}

impl TabIcon {
    /// Centered in a slot as big as the tab's other icons. With
    /// `TAB_PADDING` before the slot, its center is as far from the tab's
    /// start as the active tab's bookmark toggle's from its end.
    fn render(&self, color: &TitleColor) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(toolbar::TAB_ICON))
            .child(match self {
                TabIcon::Favicon(image) => img(ImageSource::Render(image.clone()))
                    .size(px(toolbar::FAVICON))
                    .into_any_element(),
                TabIcon::Button(glyph) => color.paint(icon(*glyph, toolbar::TAB_ICON)).into_any_element(),
                TabIcon::None => color
                    .paint(icon(Icon::NoFavicon, toolbar::TAB_ICON))
                    .into_any_element(),
            })
    }

    /// The icon in the title's color, and after it `marks` in theirs.
    fn render_with_marks(&self, marks: &[Icon], color: &TitleColor, mark_color: &MarkColors) -> Div {
        icon_row()
            .child(self.render(color))
            .children(marks.iter().map(|&mark| mark_icon(mark, mark_color)))
    }
}

/// The color of the title an icon goes with. GPUI draws an SVG in its own
/// color, not the text color it's in, so where the title brightens on hover
/// the icon has to follow by group.
#[derive(Clone)]
struct TitleColor {
    color: Hsla,
    /// While the group is hovered: this color.
    hover: Option<(SharedString, Hsla)>,
}

impl TitleColor {
    fn plain(color: Hsla) -> Self {
        Self { color, hover: None }
    }

    fn hovered(color: Hsla, group: SharedString, hover: Hsla) -> Self {
        Self {
            color,
            hover: Some((group, hover)),
        }
    }

    fn paint(&self, svg: Svg) -> Svg {
        let svg = svg.text_color(self.color);
        match self.hover.clone() {
            Some((group, hover)) => svg.group_hover(group, move |style| style.text_color(hover)),
            None => svg,
        }
    }
}

/// Between a tab's icon and its marks: their slots' margins make the space
/// between them look like the title's gap.
const MARK_GAP: f32 = 4.;

/// A mark on an inactive tab (see `Browser::tab_marks`), in a slot like the
/// icon's.
fn mark_icon(mark: Icon, colors: &MarkColors) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(toolbar::TAB_ICON))
        .child(colors.of(mark).paint(icon(mark, toolbar::TAB_ICON)))
}

/// The marks' colors: the unseen tab's asterisk in the accent, the speaker
/// in the theme's orange (`Look::sound`).
struct MarkColors {
    fresh: TitleColor,
    sound: TitleColor,
}

impl MarkColors {
    /// One color for every mark.
    fn same(color: TitleColor) -> Self {
        Self { fresh: color.clone(), sound: color }
    }

    fn of(&self, mark: Icon) -> &TitleColor {
        match mark {
            Icon::Sound => &self.sound,
            _ => &self.fresh,
        }
    }
}

/// `marks` in a row, spaced as beside a tab's icon.
fn mark_row(marks: &[Icon], color: &MarkColors) -> Div {
    icon_row().children(marks.iter().map(|&mark| mark_icon(mark, color)))
}

/// A tab's icon and marks, side by side.
fn icon_row() -> Div {
    div().flex().flex_none().items_center().gap(px(MARK_GAP))
}

/// A tab being dragged, and how it looks under the pointer meanwhile.
#[derive(Clone)]
struct DraggedTab {
    id: u64,
    icon: TabIcon,
    marks: Vec<Icon>,
    title: SharedString,
    look: Look,
    /// How far right of where the tab started to draw it.
    shift: Pixels,
}

impl DraggedTab {
    /// GPUI draws the dragged tab where the grabbed element started. The
    /// active tab is wider than this one can be, so where it's grabbed far
    /// in, this one moves along to stay under the pointer.
    fn grabbed_at(&self, offset: Point<Pixels>) -> Self {
        Self {
            shift: (offset.x - px(60.)).max(px(0.)),
            ..self.clone()
        }
    }
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let look = &self.look;
        div().pl(self.shift).child(
            div()
                .flex()
                .items_center()
                .h(px(TAB_HEIGHT))
                .max_w(px(tab_widths::MAX))
                .pl(px(TAB_PADDING))
                .pr(px(TAB_PADDING + 5.))
                .gap(px(TAB_PADDING))
                .rounded(px(TAB_RADIUS))
                .bg(tab_hover(look))
                .shadow_md()
                .font_family(look.font_family.clone())
                .text_size(toolbar::text_size(look))
                .text_color(look.text_strong)
                .child({
                    // Held, it's hovered.
                    let color = TitleColor::plain(look.text_strong);
                    self.icon.render_with_marks(&self.marks, &color, &MarkColors::same(color.clone()))
                })
                .child(div().min_w_0().truncate().child(self.title.clone())),
        )
    }
}

/// Over the tabs' pill while more tabs than fit scroll. At each end with
/// tabs past it, they fade out across the pill's rounded end, the fade
/// coming in as they scroll away from it. Around the pill, the toolbar's
/// color covers the square corners the pill clips to, where a tab scrolled
/// under an end would show outside its curve.
/// `lead`: the room before the tabs in the pill (an incognito window's
/// mask), which the fade at the start leaves clear.
fn tab_fades(scroll: f32, overflow: f32, lead: f32, look: &Look) -> Vec<Div> {
    let radius = toolbar::PILL_HEIGHT / 2.;
    // Solid over the pill's padding, then fading.
    let solid = TAB_INSET / TABS_FADE;
    let (pill, clear) = (look.pill, look.pill.opacity(0.));
    let end = |opacity: f32| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(TABS_FADE))
            .opacity(opacity.clamp(0., 1.))
    };
    vec![
        end(scroll / TABS_FADE)
            .left(px(lead))
            .when(lead == 0., |this| this.rounded_l(px(radius)))
            .bg(linear_gradient(90., linear_color_stop(pill, solid), linear_color_stop(clear, 1.))),
        end((overflow - scroll) / TABS_FADE)
            .right_0()
            .rounded_r(px(radius))
            .bg(linear_gradient(90., linear_color_stop(clear, 0.), linear_color_stop(pill, 1. - solid))),
        div()
            .absolute()
            .top(px(-radius))
            .bottom(px(-radius))
            .left(px(-radius))
            .right(px(-radius))
            .rounded(px(2. * radius))
            .border(px(radius))
            .border_color(look.bar),
    ]
}

/// `url` without its fragment: following a link within a page stays on it.
fn page_of(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.into()
        }
        Err(_) => url.to_string(),
    }
}

/// The gap between tabs `left` and `right`. Between two inactive tabs, a
/// line is drawn in it, hidden while either is hovered: the hovered tab's
/// background would all but touch it.
fn tab_gap(
    active: usize,
    hovered: Option<usize>,
    left: usize,
    right: usize,
    look: &Look,
) -> Div {
    let line = left != active && right != active;
    let hidden = hovered.is_some_and(|ix| ix == left || ix == right);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(TAB_GAP))
        .h_full()
        .when(line, |this| {
            this.child(
                div()
                    .flex_none()
                    .w(px(SEPARATOR_WIDTH))
                    .h(px(SEPARATOR_HEIGHT))
                    .rounded_full()
                    .bg(look.separator)
                    .when(hidden, |this| this.invisible()),
            )
        })
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = crate::perf::time(crate::perf::Section::Render);
        let look = cx.global::<Look>().clone();
        // An incognito window's tabs are on a pill of their own color.
        let incognito = crate::incognito::on();
        let tab_look = if incognito { look.incognito_tabs() } else { look.clone() };
        // The tab in front has been seen, however it got there: tabs opened
        // together are each made active in turn, without being drawn.
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.fresh = false;
        }
        // Another search engine chosen: the field's hint names it.
        let engine = {
            let snapshot = refresh_snapshot(&mut self.settings_snapshot);
            (snapshot.search_engine != self.search_engine).then(|| snapshot.search_engine.clone())
        };
        if let Some(engine) = engine {
            self.search_engine = engine;
            let hint = placeholder(&Searcher::current().engine().name);
            self.address.update(cx, |state, cx| state.set_placeholder(hint, window, cx));
        }
        // A download ending redraws the windows (see `toolbar::changed`).
        if !self.parked.is_empty() {
            let downloads = downloads::lock();
            self.parked
                .retain(|view| view.read(cx).browser_id().is_some_and(|id| downloads.going_in(id)));
        }
        let (can_go_back, can_go_forward, loading) = self
            .active_view()
            .map(|view| {
                let view = view.read(cx);
                (view.can_go_back(), view.can_go_forward(), view.is_loading())
            })
            .unwrap_or_default();
        // Floating over the page, or spanning the window above or below it.
        // Small until used: full while pointed at, or its field focused. Small
        // instead of rising, the same while the page keeps something under it
        // (see `floating.rs`).
        let (floats, small_mode) = {
            let (snapshot_floats, snapshot_shrinks, snapshot_show) = {
                let snapshot = refresh_snapshot(&mut self.settings_snapshot);
                (snapshot.floats, snapshot.shrinks, snapshot.show)
            };
            let under = snapshot_shrinks
                && self.active_view().is_some_and(|view| view.read(cx).lift() > 0.);
            (snapshot_floats, snapshot_floats && (snapshot_show == Show::Small || under))
        };
        let full = !small_mode || self.toolbar_hovered || self.address_focused(window, cx);
        self.small = false;
        let active_host = self.active_host(cx);
        let shown = {
            let snapshot = refresh_snapshot(&mut self.settings_snapshot);
            Shown::read(active_host.as_deref(), snapshot)
        };
        let (left, right) = (shown.left(), shown.right());
        // Inactive tabs share what the active tab leaves of the middle pill.
        let widest = toolbar_width(window.viewport_size().width / px(1.), floats);
        let middle = widest
            - 2. * toolbar_padding(floats)
            - toolbar::pill_width(left)
            - toolbar::pill_width(right)
            - PILL_GAP * ((left > 0) as u8 + (right > 0) as u8) as f32
            - 2. * TAB_INSET
            - if crate::incognito::on() { INCOGNITO_ROOM } else { 0. };
        let now = Instant::now();
        self.tab_target = tab_widths::target(middle, self.tabs.len(), TAB_GAP);
        // The floating toolbar is only as wide as its tabs need.
        if floats {
            self.tab_target = self.tab_target.collapsed();
        }
        let target = self.frozen_widths.unwrap_or(self.tab_target);
        self.tab_widths.begin(middle, cx.reduce_motion());
        self.fades.begin(cx.reduce_motion());
        // The room the floating toolbar kept while widths were frozen
        // shrinks away once they aren't.
        if self.frozen_widths.is_none()
            && let Some(kept) = self.kept_room.take()
        {
            self.tab_widths.shrink_away(kept - self.tabs_room, now);
        }
        // The space closed tabs leave, shrinking away.
        let closing = |space: f32| {
            (space > 0.).then(|| div().flex_none().w(px(space)).into_any_element())
        };
        let mut tabs = Vec::with_capacity(self.tabs.len() * 2 + 1);
        let mut tabs_room = 0.;
        for ix in 0..self.tabs.len() {
            let id = self.tabs[ix].id;
            if ix > 0 {
                tabs.push(tab_gap(self.active, self.hovered_tab, ix - 1, ix, &tab_look).into_any_element());
                tabs_room += TAB_GAP;
            }
            let space = self.tab_widths.closing_before(Some(id), now);
            tabs.extend(closing(space));
            let to = if ix == self.active { target.active } else { target.inactive };
            let width = self.tab_widths.width(id, to, now);
            tabs_room += space + width;
            tabs.push(if ix == self.active {
                let hovered = self.active_hovered || self.grab_hovered;
                let controls = self.fades.opacity(id | ACTIVE_CONTROLS, hovered, now);
                self.render_active_tab(width, controls, shown, &tab_look, window, cx)
            } else {
                // Narrow tabs have no close button.
                let hovered = shown.close_tab && self.hovered_tab == Some(ix) && width >= tab_widths::TITLED_MIN;
                let close = self.fades.opacity(id, hovered, now);
                self.render_tab(ix, width, close, &tab_look, cx)
            });
        }
        let space = self.tab_widths.closing_before(None, now);
        tabs.extend(closing(space));
        tabs_room += space;
        let ids: Vec<u64> = self.tabs.iter().map(|tab| tab.id).collect();
        let resizing = self.tab_widths.end(&ids, now);
        let fading = self.fades.end(now);
        // More tabs than fit scroll, as far as the widths they're heading
        // for allow. The active tab comes into view when another tab becomes
        // active, it moves, or the room changes.
        let pitch = target.inactive + TAB_GAP;
        let content = target.active + self.tabs.len().saturating_sub(1) as f32 * pitch;
        let limit = (content - middle).max(0.);
        let ease = !self.tab_widths.snaps();
        self.tab_scroll.limit(limit, ease, now);
        if let Some(tab) = self.tabs.get(self.active) {
            let revealed = Some((tab.id, self.active, middle));
            if self.revealed != revealed {
                self.revealed = revealed;
                // Clear of the fades at the ends.
                let start = self.active as f32 * pitch - TABS_FADE;
                let end = start + target.active + 2. * TABS_FADE;
                self.tab_scroll.reveal(start, end, middle, limit, ease, now);
            }
        }
        self.scroll_limit = limit;
        let overflow = (tabs_room - middle).max(0.);
        let scroll = self.tab_scroll.offset(overflow, now);
        if resizing || fading || self.tab_scroll.moving(now) {
            window.request_animation_frame();
        }
        // The floating toolbar's width: what its tabs take, up to the widest
        // it gets. While widths are frozen it keeps the room the tabs had
        // before the close, so the next tab slides under the pointer, as in
        // the full-width toolbar, rather than the toolbar narrowing around it.
        let floating = floats.then(|| {
            let room = if self.frozen_widths.is_some() {
                let kept = *self.kept_room.get_or_insert(self.tabs_room.max(tabs_room));
                kept.max(tabs_room)
            } else {
                tabs_room
            };
            (widest - middle + room).min(widest)
        });
        self.tabs_room = tabs_room;

        let row = div()
            .flex()
            .items_center()
            .px(px(toolbar_padding(floats)))
            .gap(px(PILL_GAP))
            .bg(look.bar)
            .font_family(look.font_family.clone())
            .text_size(toolbar::text_size(&look))
            .when(left > 0, |this| {
                this.child(
                    pill()
                        .px(px(toolbar::PILL_PADDING))
                        .gap(px(toolbar::PILL_PADDING))
                        .when(shown.back, |this| {
                            this.child(icon_button("back", Icon::Back, can_go_back, &look).when(
                                can_go_back,
                                |this| {
                                    this.on_click(cx.listener(|this, _, _, cx| {
                                        this.with_active_view(cx, WebView::go_back)
                                    }))
                                },
                            ))
                        })
                        .when(shown.forward, |this| {
                            this.child(
                                icon_button("forward", Icon::Forward, can_go_forward, &look).when(
                                    can_go_forward,
                                    |this| {
                                        this.on_click(cx.listener(|this, _, _, cx| {
                                            this.with_active_view(cx, WebView::go_forward)
                                        }))
                                    },
                                ),
                            )
                        })
                        .when(shown.reload, |this| {
                            this.child(if loading {
                                icon_button("stop", Icon::Stop, true, &look).on_click(cx.listener(
                                    |this, _, _, cx| this.with_active_view(cx, WebView::stop),
                                ))
                            } else {
                                icon_button("reload", Icon::Reload, self.active_view().is_some(), &look)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.with_active_view(cx, WebView::reload)
                                    }))
                            })
                        }),
                )
            })
            .child({
                let lead = if incognito { INCOGNITO_ROOM } else { 0. };
                pill()
                    .id("tabs")
                    .bg(tab_look.pill)
                    .flex_1()
                    .min_w_0()
                    .p(px(TAB_INSET))
                    .overflow_hidden()
                    // Widths kept after closing a tab follow the room again.
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered && this.frozen_widths.take().is_some() {
                            cx.notify();
                        }
                    }))
                    // A double-click's second click may land between the tabs
                    // as they move (see `double_click`).
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.double_click(event, window, cx);
                    }))
                    // The right button's release, over the tabs or anywhere
                    // else, ends a hold on a tab (see `hold_right`).
                    .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, window, cx| {
                        if event.button == MouseButton::Right {
                            this.release_right(window, cx);
                        }
                    }))
                    .on_mouse_up_out(
                        MouseButton::Right,
                        cx.listener(|this, _, window, cx| this.release_right(window, cx)),
                    )
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        this.scroll_tabs(event, cx)
                    }))
                    // Incognito, a mask leads the tabs.
                    .when(incognito, |this| {
                        this.child(
                            icon(Icon::Incognito, INCOGNITO_ICON)
                                .flex_none()
                                .ml(px(INCOGNITO_LEAD - TAB_INSET))
                                .mr(px(INCOGNITO_LEAD))
                                .text_color(tab_look.text),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h_full()
                            .ml(px(-scroll))
                            .children(tabs),
                    )
                    .when(overflow > 0., |this| this.children(tab_fades(scroll, overflow, lead, &tab_look)))
            })
            .when(right > 0, |this| {
                this.child(
                    pill()
                        .px(px(toolbar::PILL_PADDING))
                        .gap(px(toolbar::PILL_PADDING))
                        .when(shown.new_tab, |this| {
                            this.child(icon_button("new-tab", Icon::NewTab, true, &look).on_click(
                                cx.listener(|this, _, window, cx| this.open_tab(None, window, cx)),
                            ))
                        })
                        .when(shown.dark_pages, |this| {
                            let tint = shown.dark.then_some(look.accent);
                            let host = active_host.clone();
                            this.child(toolbar::tinted_icon_button("dark-pages", Icon::DarkPages, true, tint, &look).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    crate::dark::toggle_for_host(host.as_deref());
                                    cx.notify();
                                }),
                            ))
                        })
                        .when(shown.ad_block_site, |this| {
                            // The site in front's, where it's a site.
                            let host = self
                                .active_view()
                                .and_then(|view| Url::parse(&view.read(cx).url()).ok())
                                .filter(|url| matches!(url.scheme(), "http" | "https"))
                                .and_then(|url| url.host_str().map(str::to_string));
                            let skipped = host.as_deref().is_some_and(settings::ad_block_skips);
                            let glyph = if skipped { Icon::AdBlockOff } else { Icon::AdBlock };
                            this.child(icon_button("ad-block-site", glyph, host.is_some(), &look).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let Some(host) = &host else { return };
                                    settings::lock().set_ad_block_for(host, skipped);
                                    // The page again, with blocking as now set.
                                    this.with_active_view(cx, WebView::reload);
                                    cx.notify();
                                }),
                            ))
                        })
                        .when(shown.downloads, |this| {
                            let tint = shown.new_download.then_some(look.accent);
                            this.child(toolbar::tinted_icon_button("downloads", Icon::Downloads, true, tint, &look).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.show_page(pages::DOWNLOADS_URL, window, cx)
                                }),
                            ))
                        })
                        .when(shown.bookmarks, |this| {
                            this.child(icon_button("bookmarks", Icon::Bookmarks, true, &look).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.show_page(pages::BOOKMARKS_URL, window, cx)
                                }),
                            ))
                        })
                        .when(shown.history, |this| {
                            this.child(icon_button("history", Icon::History, true, &look).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.show_page(pages::HISTORY_URL, window, cx)
                                }),
                            ))
                        })
                        // Always but in incognito, which has no settings: it's
                        // the way to show the others again.
                        .when(shown.settings, |this| {
                            this.child(icon_button("settings", Icon::Settings, true, &look).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.show_page(pages::SETTINGS_URL, window, cx)
                                }),
                            ))
                        }),
                )
            });
        let Some(width) = floating else {
            return row.size_full().into_any_element();
        };
        // Centered in the room it has, fully rounded: its pills, as far in
        // from its edges on all sides, follow its curve. Lifted off the
        // page by its shadow; the page beside it takes the pointer. Small
        // until used, it morphs between the site and the full toolbar (see
        // `floating::Morph`).
        let shape = self
            .morph
            .get_or_insert_with(|| crate::floating::Morph::new(full))
            .at(full, now, cx.reduce_motion());
        self.small = shape.width < 1.;
        let height = toolbar_height(true);
        // The site, only measured where it may show.
        let (small, small_width) = if small_mode || shape.width < 1. {
            let (small, small_width) = self.render_small(&look, window, cx);
            let small_width = self
                .small_width
                .get_or_insert_with(|| crate::floating::Tween::new(small_width))
                .at(small_width, motion::RESIZE, now, cx.reduce_motion());
            (Some(small), small_width)
        } else {
            (None, width)
        };
        if self.morph.as_ref().is_some_and(|morph| morph.moving(now))
            || self.small_width.as_ref().is_some_and(|width| width.moving(now))
        {
            window.request_animation_frame();
        }
        let shown_width = small_width + (width - small_width) * shape.width;
        div()
            .flex()
            .justify_center()
            .size_full()
            .child(
                div()
                    .id("floating-toolbar")
                    .relative()
                    .flex_none()
                    .w(px(shown_width))
                    .h_full()
                    .rounded(px(height / 2.))
                    .bg(look.bar)
                    .shadow(toolbar::elevation_5())
                    .when(shape.width < 1., |this| this.overflow_hidden())
                    .occlude()
                    .child({
                        let floating_bounds = self.floating_bounds.clone();
                        canvas(move |bounds, _, _| floating_bounds.set(Some(bounds)), |_, _, _, _| {})
                            .absolute()
                            .size_full()
                    })
                    // Small until used, pointed at by where the pointer is,
                    // not GPUI's hover: the active tab's grab area occludes
                    // the toolbar behind it, so over it (or the bookmark
                    // toggle on it) the toolbar would shrink, then grow under
                    // the pointer again, over and over.
                    .when(small_mode, |this| {
                        let browser = cx.weak_entity();
                        this.child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    let hover = move |hovered: bool, cx: &mut App| {
                                        browser.update(cx, |this, cx| this.hover_toolbar(hovered, cx)).ok();
                                    };
                                    let hover_out = hover.clone();
                                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                        if phase == DispatchPhase::Capture {
                                            hover(bounds.contains(&event.position), cx);
                                        }
                                    });
                                    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                                        if phase == DispatchPhase::Capture {
                                            hover_out(false, cx);
                                        }
                                    });
                                },
                            )
                            .absolute()
                            .size_full(),
                        )
                    })
                    // The full toolbar, centered; drawn while narrower too,
                    // unseen, so its field keeps focus.
                    .when(full || shape.full > 0., |this| {
                        this.child(
                            row.absolute()
                                .top_0()
                                .left(px((shown_width - width) / 2.))
                                .w(px(width))
                                .h_full()
                                .rounded(px(height / 2.))
                                .opacity(shape.full),
                        )
                    })
                    .when_some(small.filter(|_| shape.small > 0.), |this, small| {
                        this.child(small.absolute().inset_0().opacity(shape.small))
                    })
                    // Its outline (`floating_outline`), over the rest and out
                    // of the layout: a border of the toolbar itself would
                    // move everything in it by its width. It takes no
                    // pointer input.
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(height / 2.))
                            .border_1()
                            .border_color(floating_outline(look.bar)),
                    )
                    .when(!full, |this| {
                        this.on_click(cx.listener(|this, _, window, cx| this.focus_address(window, cx)))
                    }),
            )
            .into_any_element()
    }
}

/// The settings the toolbar reads each frame, as of their generation:
/// taken under the lock once per change, not per frame.
struct SettingsSnapshot {
    generation: u64,
    search_engine: String,
    position: Position,
    show: Show,
    toolbar_key: &'static str,
    floats: bool,
    shrinks: bool,
    tooltips: bool,
    back: bool,
    forward: bool,
    reload: bool,
    close_tab: bool,
    bookmark_tab: bool,
    new_tab: bool,
    dark_pages_button: bool,
    ad_block_site_button: bool,
    ad_block: bool,
    downloads_button: bool,
    bookmarks: bool,
    history: bool,
}

/// `cache` refreshed if the settings moved since it was taken.
fn refresh_snapshot(cache: &mut Option<SettingsSnapshot>) -> &SettingsSnapshot {
    let generation = settings::generation();
    if cache.as_ref().is_some_and(|snapshot| snapshot.generation == generation) {
        return cache.as_ref().unwrap();
    }
    let settings = settings::lock();
    *cache = Some(SettingsSnapshot {
        generation,
        search_engine: settings.search_engine().to_string(),
        position: settings.position(),
        show: settings.show(),
        toolbar_key: settings.toolbar_key(),
        floats: settings.floats(),
        shrinks: settings.shrinks(),
        tooltips: settings.is_on(Toggle::Tooltips),
        back: settings.shown(Button::Back),
        forward: settings.shown(Button::Forward),
        reload: settings.shown(Button::Reload),
        close_tab: settings.shown(Button::CloseTab),
        bookmark_tab: settings.shown(Button::BookmarkTab),
        new_tab: settings.shown(Button::NewTab),
        dark_pages_button: settings.shown(Button::DarkPages),
        ad_block_site_button: settings.shown(Button::AdBlockSite),
        ad_block: settings.is_on(Toggle::AdBlock),
        downloads_button: settings.shown(Button::Downloads),
        bookmarks: settings.shown(Button::Bookmarks),
        history: settings.shown(Button::History),
    });
    cache.as_ref().unwrap()
}

/// Which of the toolbar's buttons show (see `settings.rs`), read as the
/// toolbar draws.
#[derive(Clone, Copy)]
struct Shown {
    back: bool,
    forward: bool,
    reload: bool,
    close_tab: bool,
    bookmark_tab: bool,
    new_tab: bool,
    /// Force dark mode's button (dark themes only), and whether
    /// dark mode is forced on the site in front.
    dark_pages: bool,
    dark: bool,
    /// Ad blocking's button for the site in front, where blocking is on.
    ad_block_site: bool,
    /// Where shown, and the list has something in it.
    downloads: bool,
    /// A download the downloads page hasn't shown yet.
    new_download: bool,
    bookmarks: bool,
    history: bool,
    /// Not in incognito, which has no settings.
    settings: bool,
}

impl Shown {
    fn read(active_host: Option<&str>, snapshot: &SettingsSnapshot) -> Self {
        let downloads = downloads::lock();
        Self {
            back: snapshot.back,
            forward: snapshot.forward,
            reload: snapshot.reload,
            close_tab: snapshot.close_tab,
            bookmark_tab: snapshot.bookmark_tab,
            new_tab: snapshot.new_tab,
            // Shown only under a dark theme, where forcing dark
            // mode is available (see dark.rs).
            dark_pages: snapshot.dark_pages_button && crate::dark::available(),
            dark: crate::dark::on_for_host(active_host),
            ad_block_site: snapshot.ad_block_site_button && snapshot.ad_block,
            downloads: snapshot.downloads_button && !downloads.is_empty(),
            new_download: downloads.unseen(),
            bookmarks: snapshot.bookmarks,
            history: snapshot.history,
            settings: !crate::incognito::on(),
        }
    }

    /// The buttons in the left pill.
    fn left(&self) -> usize {
        [self.back, self.forward, self.reload].into_iter().filter(|&shown| shown).count()
    }

    /// The buttons in the right pill, settings included.
    fn right(&self) -> usize {
        [self.new_tab, self.dark_pages, self.ad_block_site, self.downloads, self.bookmarks, self.history, self.settings]
            .into_iter()
            .filter(|&shown| shown)
            .count()
    }
}

/// Bold for the parts of `bold` in `within`, relative to its start.
fn bold_styles(bold: &[Range<usize>], within: Range<usize>) -> Vec<(Range<usize>, HighlightStyle)> {
    bold.iter()
        .map(|range| range.start.max(within.start)..range.end.min(within.end))
        .filter(|range| range.start < range.end)
        .map(|range| {
            let style = HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            };
            (range.start - within.start..range.end - within.start, style)
        })
        .collect()
}

/// `text`, cut to `max` characters with an ellipsis if longer.
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's prelude has a `test` macro of its own.
    use super::{ellipsize, floating_offset};

    #[test]
    fn keeps_the_floating_toolbar_on_screen() {
        assert_eq!(floating_offset(0., 66., 600.), 48.);
        assert_eq!(floating_offset(100., 66., 600.), 134.);
        assert_eq!(floating_offset(599., 66., 600.), 48.);
        assert_eq!(floating_offset(100., 66., 150.), 48.);
    }

    #[test]
    fn shortens_long_searches_for_the_menu() {
        assert_eq!(ellipsize("short", 30), "short");
        assert_eq!(ellipsize("exactly ten", 11), "exactly ten");
        assert_eq!(ellipsize("one two three four", 9), "one two…");
        assert_eq!(ellipsize("æøå æøå æøå", 5), "æøå…");
    }
}
