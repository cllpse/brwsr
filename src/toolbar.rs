//! The toolbar's pieces: on the left back, forward and reload; in the
//! middle the tabs; on the right new tab, downloads, bookmarks, history and
//! settings, each group in a pill, of which only the tabs' is filled. All
//! but settings can be hidden (see `settings.rs`). This module holds the
//! icons (`assets/icons`, Material Symbols) and the shared pieces;
//! `browser.rs` lays them out, and the colors and font come from the
//! desktop's theme (`theme.rs`).
//!
//! Sizes are a 56 px high design at 1.25×, each rounded to a whole pixel:
//! on a display at scale 1, an edge between pixels is drawn blurred. The
//! tabs' icons are 24 px rather than 25, the size Material Symbols are drawn
//! for, which also keeps a 20 px favicon centered on a whole pixel. Inside
//! the pills, every gap is 4 px, and buttons and tabs fill the rest.

use crate::theme::Look;
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::{borrow::Cow, sync::OnceLock};

/// The toolbar's height, in logical pixels.
pub const HEIGHT: f32 = 70.;

/// The pills' height. They're fully rounded.
pub const PILL_HEIGHT: f32 = 50.;

/// Inside a pill: between its edges and the buttons or tabs in it, and
/// between them.
pub const PILL_PADDING: f32 = 4.;

/// A round button, as tall as a tab, and its icon.
const BUTTON: f32 = PILL_HEIGHT - 2. * PILL_PADDING;
const BUTTON_ICON: f32 = 30.;

/// A pill of `buttons` buttons; none take no room.
pub fn pill_width(buttons: usize) -> f32 {
    if buttons == 0 {
        0.
    } else {
        (buttons + 1) as f32 * PILL_PADDING + buttons as f32 * BUTTON
    }
}

/// A tab's icons: bookmark, close, and the slot its favicon sits in.
pub const TAB_ICON: f32 = 24.;

/// A favicon.
pub const FAVICON: f32 = 20.;

/// The toolbar's text, relative to the theme's size: less than the rest of
/// the toolbar grew by.
const TEXT_SCALE: f32 = 1.125;

/// The toolbar's text size: the theme's, scaled by `TEXT_SCALE` and rounded
/// to a whole pixel.
pub fn text_size(look: &Look) -> Pixels {
    (look.font_size * TEXT_SCALE).round()
}

#[derive(Clone, Copy)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Stop,
    NewTab,
    Downloads,
    Bookmarks,
    History,
    Settings,
    Bookmark,
    BookmarkFilled,
    Close,
    /// On an inactive tab playing sound.
    Sound,
    /// On a tab opened and not yet brought to the front.
    Fresh,
    /// In place of a page's favicon while it has none, or a tab's before it
    /// has a page.
    NoFavicon,
    /// A mask, before the tabs of an incognito window.
    Incognito,
    /// Force dark mode for the site (see `dark.rs`).
    DarkPages,
    /// Ad blocking on for the site in front, and off.
    AdBlock,
    AdBlockOff,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Icon::Back => "brwsr/back.svg",
            Icon::Forward => "brwsr/forward.svg",
            Icon::Reload => "brwsr/reload.svg",
            Icon::Stop | Icon::Close => "brwsr/close.svg",
            Icon::NewTab => "brwsr/new-tab.svg",
            Icon::Downloads => "brwsr/downloads.svg",
            Icon::Bookmarks => "brwsr/bookmarks.svg",
            Icon::History => "brwsr/history.svg",
            Icon::Settings => "brwsr/settings.svg",
            Icon::Bookmark => "brwsr/bookmark.svg",
            Icon::BookmarkFilled => "brwsr/bookmark-filled.svg",
            Icon::Sound => "brwsr/sound.svg",
            Icon::Fresh => "brwsr/fresh.svg",
            Icon::NoFavicon => "brwsr/no-favicon.svg",
            Icon::Incognito => "brwsr/incognito.svg",
            Icon::DarkPages => "brwsr/dark-pages.svg",
            Icon::AdBlock => "brwsr/ad-block.svg",
            Icon::AdBlockOff => "brwsr/ad-block-off.svg",
        }
    }
}

/// `icon` at `size` logical pixels. Give it a `text_color`: GPUI draws an
/// SVG in its own text color, not an inherited one.
pub fn icon(icon: Icon, size: f32) -> Svg {
    svg().path(icon.path()).flex_none().size(px(size))
}

/// GPUI Kit's icons plus the toolbar's.
pub struct Assets;

const ICONS: &[(&str, &[u8])] = &[
    (
        "brwsr/back.svg",
        include_bytes!("../assets/icons/back.svg"),
    ),
    (
        "brwsr/forward.svg",
        include_bytes!("../assets/icons/forward.svg"),
    ),
    (
        "brwsr/reload.svg",
        include_bytes!("../assets/icons/reload.svg"),
    ),
    (
        "brwsr/close.svg",
        include_bytes!("../assets/icons/close.svg"),
    ),
    (
        "brwsr/new-tab.svg",
        include_bytes!("../assets/icons/new-tab.svg"),
    ),
    (
        "brwsr/downloads.svg",
        include_bytes!("../assets/icons/downloads.svg"),
    ),
    (
        "brwsr/bookmarks.svg",
        include_bytes!("../assets/icons/bookmarks.svg"),
    ),
    (
        "brwsr/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "brwsr/history.svg",
        include_bytes!("../assets/icons/history.svg"),
    ),
    (
        "brwsr/bookmark.svg",
        include_bytes!("../assets/icons/bookmark.svg"),
    ),
    (
        "brwsr/sound.svg",
        include_bytes!("../assets/icons/sound.svg"),
    ),
    (
        "brwsr/fresh.svg",
        include_bytes!("../assets/icons/fresh.svg"),
    ),
    (
        "brwsr/no-favicon.svg",
        include_bytes!("../assets/icons/no-favicon.svg"),
    ),
    (
        "brwsr/bookmark-filled.svg",
        include_bytes!("../assets/icons/bookmark-filled.svg"),
    ),
    (
        "brwsr/incognito.svg",
        include_bytes!("../assets/icons/incognito.svg"),
    ),
    (
        "brwsr/dark-pages.svg",
        include_bytes!("../assets/icons/dark-pages.svg"),
    ),
    (
        "brwsr/ad-block.svg",
        include_bytes!("../assets/icons/ad-block.svg"),
    ),
    (
        "brwsr/ad-block-off.svg",
        include_bytes!("../assets/icons/ad-block-off.svg"),
    ),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// A fully rounded group of controls, unfilled: only the tabs' pill takes
/// the pill color, the buttons sit on the toolbar.
pub fn pill() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(PILL_HEIGHT))
        .rounded(px(PILL_HEIGHT / 2.))
}

/// Material 3's elevation level 1 at a quarter strength, under the active
/// tab: lifts it off its pill. See `elevation`.
pub fn elevation_1() -> Vec<BoxShadow> {
    elevation((1., 2.), (1., 3., 1.), 0.25)
}

/// Material 3's elevation level 3, under the context menu. See
/// `elevation`.
pub fn elevation_3() -> Vec<BoxShadow> {
    elevation((1., 3.), (4., 8., 3.), 1.)
}

/// Material 3's elevation level 5 at five eighths strength (half, then a
/// quarter darker), under the floating toolbar. See `elevation`.
pub fn elevation_5() -> Vec<BoxShadow> {
    elevation((4., 4.), (8., 12., 6.), 0.625)
}

/// A Material 3 elevation, as Material's own components draw it: a key
/// shadow (`key`: y and blur, black at 30%) over an ambient one (`ambient`:
/// y, blur and spread, black at 15%), their opacities scaled by `strength`.
/// Those are CSS blurs; GPUI's blur radius is the Gaussian's sigma, half of
/// one.
fn elevation(key: (f32, f32), ambient: (f32, f32, f32), strength: f32) -> Vec<BoxShadow> {
    let shadow = |y: f32, blur: f32, spread: f32, alpha: f32| BoxShadow {
        color: hsla(0., 0., 0., alpha * strength),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur / 2.),
        spread_radius: px(spread),
        inset: false,
    };
    vec![
        shadow(ambient.0, ambient.1, ambient.2, 0.15),
        shadow(key.0, key.1, 0., 0.3),
    ]
}

/// A round button with an icon. Disabled buttons are dimmed and
/// don't react to the pointer; give enabled ones an `on_click`. On the
/// toolbar itself, not in a filled pill, a hovered button takes the pill
/// color: a step down from the hover color the tabs take on their pill.
pub fn icon_button(id: &'static str, glyph: Icon, enabled: bool, look: &Look) -> Stateful<Div> {
    tinted_icon_button(id, glyph, enabled, None, look)
}

/// An icon button whose icon is `tint` rather than the text's color, hovered
/// too: the downloads button with a download not yet seen.
pub fn tinted_icon_button(id: &'static str, glyph: Icon, enabled: bool, tint: Option<Hsla>, look: &Look) -> Stateful<Div> {
    let (hover, strong) = (look.pill, tint.unwrap_or(look.text_strong));
    div()
        .id(id)
        .group(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(BUTTON))
        .rounded_full()
        .when(enabled, |this| {
            this.cursor_pointer().hover(move |style| style.bg(hover))
        })
        .child(
            icon(glyph, BUTTON_ICON)
                .text_color(if !enabled { look.disabled } else { tint.unwrap_or(look.text) })
                .when(enabled, |this| {
                    this.group_hover(id, move |style| style.text_color(strong))
                }),
        )
}

/// Wakes `watch` from any thread.
static CHANGED: OnceLock<mpsc::UnboundedSender<()>> = OnceLock::new();

/// Something the toolbar shows changed off GPUI's thread (a setting, the
/// downloads): the windows redraw.
pub fn changed() {
    if let Some(changed) = CHANGED.get() {
        let _ = changed.unbounded_send(());
    }
}

/// Redraws the windows whenever `changed` is called. Call once, at start.
pub fn watch(cx: &mut App) {
    let (sender, mut receiver) = mpsc::unbounded();
    if CHANGED.set(sender).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while receiver.next().await.is_some() {
            while receiver.try_recv().is_ok() {}
            // Redraws cached views too, as the toolbar is. Keys and dark
            // pages follow the settings too.
            cx.update(|cx| {
                crate::browser::settings_changed(cx);
                cx.refresh_windows()
            });
        }
    })
    .detach();
}
