//! The clipboard between pages and the desktop.
//!
//! Chromium keeps its clipboard in X11, on XWayland: its frames need
//! ozone's X11 backend (see `cef_app.rs`). Hyprland hands X11 clients the
//! desktop's (Wayland) clipboard, and takes theirs, only while an XWayland
//! window has the keyboard, and brwsr's window is a Wayland one. So pages
//! could neither paste text copied in other apps (Hyprland refused a read of
//! it from an unfocused X11 client) nor copy out (Chromium held the X11
//! clipboard; the desktop's stayed empty).
//!
//! brwsr carries text across itself, from a thread with its own X11
//! connection:
//! - out: when another X11 client (Chromium) takes the X11 clipboard, the
//!   thread reads its text, and its HTML, and GPUI puts the text on the
//!   desktop's clipboard;
//! - in: before a page pastes (Ctrl+V, Ctrl+Shift+V, Shift+Insert, the
//!   menu's Paste), GPUI reads the desktop's text and the thread takes the
//!   X11 clipboard with it, for Chromium to read. If it's the text a page
//!   copied, the page's HTML goes along, so pasting between pages keeps
//!   formatting. Only then: the desktop's clipboard isn't read as the
//!   window comes and goes, so a page's own paste button (the async
//!   Clipboard API) sees what was last pasted or copied in brwsr.
//!
//! Only text: images and files stay where they were copied.
//!
//! Only off screen (`BRWSR_OFF_SCREEN=1`): embedded pages run Chromium on
//! Wayland, which shares the desktop's clipboard itself (see embed.rs).

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{App, AsyncApp, ClipboardItem};
use std::{
    io::{Read as _, Write as _},
    os::{fd::AsRawFd as _, unix::net::UnixStream},
    sync::{Mutex, OnceLock, mpsc as sync_mpsc},
    time::Duration,
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xfixes::{self, ConnectionExt as _},
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
            WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

/// How long a paste waits for the thread to take the X11 clipboard.
const OFFER_WAIT: Duration = Duration::from_millis(250);

/// The thread's inbox, and a socket that wakes it.
struct Bridge {
    commands: sync_mpsc::Sender<Offer>,
    wake: Mutex<UnixStream>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// The desktop's text, for the thread to hold the X11 clipboard with; it
/// answers once Chromium can read it.
struct Offer {
    text: String,
    done: sync_mpsc::SyncSender<()>,
}

/// Starts the thread. Without X11 (no `DISPLAY`), or with Chromium on
/// Wayland, there's nothing to bridge.
pub fn init(cx: &mut App) {
    if crate::embed::on() {
        return;
    }
    let Ok(atoms) = X11::connect() else { return };
    let Ok((wake, woken)) = UnixStream::pair() else {
        return;
    };
    let _ = woken.set_nonblocking(true);
    let (commands, offers) = sync_mpsc::channel();
    let (copied, mut copies) = mpsc::unbounded();
    let thread = std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || atoms.run(offers, woken, copied));
    if thread.is_err() {
        return;
    }
    let _ = BRIDGE.set(Bridge {
        commands,
        wake: Mutex::new(wake),
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(text) = copies.next().await {
            cx.update(|cx| {
                // Not again if it's there already (it came from the desktop).
                if desktop_text(cx).as_deref() != Some(text.as_str()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            });
        }
    })
    .detach();
}

/// Gives pages the desktop's text to paste: call before a paste. Waits
/// (briefly) until Chromium can read it.
pub fn offer_to_pages(cx: &App) {
    let Some(bridge) = BRIDGE.get() else { return };
    let Some(text) = desktop_text(cx) else { return };
    let (done, finished) = sync_mpsc::sync_channel(1);
    if bridge.commands.send(Offer { text, done }).is_err() {
        return;
    }
    if let Ok(mut wake) = bridge.wake.lock() {
        let _ = wake.write_all(&[1]);
    }
    let _ = finished.recv_timeout(OFFER_WAIT);
}

fn desktop_text(cx: &App) -> Option<String> {
    cx.read_from_clipboard()?
        .text()
        .filter(|text| !text.is_empty())
}

/// What the X11 clipboard holds as text, in the formats served.
#[derive(Clone)]
struct Contents {
    text: String,
    html: Option<Vec<u8>>,
}

/// The thread's X11 connection, its window, and the atoms it uses.
struct X11 {
    conn: RustConnection,
    window: Window,
    clipboard: Atom,
    targets: Atom,
    utf8: Atom,
    text: Atom,
    plain: Atom,
    plain_utf8: Atom,
    html: Atom,
    incr: Atom,
    /// Where a read's text and HTML land.
    text_property: Atom,
    html_property: Atom,
}

impl X11 {
    fn connect() -> Result<Self, Box<dyn std::error::Error>> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let atom = |name: &[u8]| -> Result<Atom, Box<dyn std::error::Error>> {
            Ok(conn.intern_atom(false, name)?.reply()?.atom)
        };
        let x11 = Self {
            window,
            clipboard: atom(b"CLIPBOARD")?,
            targets: atom(b"TARGETS")?,
            utf8: atom(b"UTF8_STRING")?,
            text: atom(b"TEXT")?,
            plain: atom(b"text/plain")?,
            plain_utf8: atom(b"text/plain;charset=utf-8")?,
            html: atom(b"text/html")?,
            incr: atom(b"INCR")?,
            text_property: atom(b"BRWSR_CLIPBOARD_TEXT")?,
            html_property: atom(b"BRWSR_CLIPBOARD_HTML")?,
            conn,
        };
        x11.conn.xfixes_query_version(5, 0)?.reply()?;
        x11.conn.xfixes_select_selection_input(
            window,
            x11.clipboard,
            xfixes::SelectionEventMask::SET_SELECTION_OWNER
                | xfixes::SelectionEventMask::SELECTION_WINDOW_DESTROY
                | xfixes::SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?;
        x11.conn.flush()?;
        Ok(x11)
    }

    /// Serves and reads the X11 clipboard until the connection fails.
    fn run(
        self,
        offers: sync_mpsc::Receiver<Offer>,
        mut woken: UnixStream,
        copied: mpsc::UnboundedSender<String>,
    ) {
        let mut state = State::default();
        loop {
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(event)) => self.handle(event, &mut state, &copied),
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            while let Ok(offer) = offers.try_recv() {
                self.offer(offer, &mut state);
            }
            if self.conn.flush().is_err() {
                return;
            }
            let mut fds = [
                libc::pollfd {
                    fd: self.conn.stream().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: woken.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: two valid descriptors this thread holds, for poll(2).
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) };
            let _ = woken.read(&mut [0; 64]);
        }
    }

    fn handle(&self, event: Event, state: &mut State, copied: &mpsc::UnboundedSender<String>) {
        match event {
            // Someone else took the clipboard: read what they copied. The
            // desktop's own X11 stand-in refuses (as with Chromium), so only
            // what pages copy comes out.
            Event::XfixesSelectionNotify(event) if event.selection == self.clipboard => {
                state.owner = event.owner;
                state.reading = None;
                if event.owner != self.window && event.owner != x11rb::NONE {
                    state.held = None;
                    state.reading = Some(Reading::new(event.owner));
                    for (target, property) in [
                        (self.utf8, self.text_property),
                        (self.html, self.html_property),
                    ] {
                        let _ = self.conn.convert_selection(
                            self.window,
                            self.clipboard,
                            target,
                            property,
                            event.selection_timestamp,
                        );
                    }
                }
            }
            Event::SelectionNotify(event) if event.requestor == self.window => {
                let Some(reading) = &mut state.reading else {
                    return;
                };
                let value = (event.property != x11rb::NONE)
                    .then(|| self.take_property(event.property))
                    .flatten();
                if event.target == self.utf8 {
                    reading.text = Some(value);
                } else if event.target == self.html {
                    reading.html = Some(value);
                }
                if let (Some(text), Some(html)) = (&reading.text, &reading.html) {
                    let text = text
                        .as_deref()
                        .and_then(|text| std::str::from_utf8(text).ok());
                    if let Some(text) = text.filter(|text| !text.is_empty()) {
                        let contents = Contents {
                            text: text.to_string(),
                            html: html.clone(),
                        };
                        let _ = copied.unbounded_send(contents.text.clone());
                        state.copied = Some((reading.owner, contents));
                    }
                    state.reading = None;
                }
            }
            Event::SelectionRequest(request) => self.answer(&request, state),
            Event::SelectionClear(event) if event.selection == self.clipboard => {
                state.held = None;
            }
            _ => {}
        }
    }

    /// A read's value, unless it's missing or comes in pieces (INCR, for
    /// more than an X11 request holds: megabytes).
    fn take_property(&self, property: Atom) -> Option<Vec<u8>> {
        let reply = self
            .conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX / 4)
            .ok()?
            .reply()
            .ok()?;
        (reply.type_ != self.incr && reply.format == 8).then_some(reply.value)
    }

    /// Takes the X11 clipboard with the desktop's text, unless the page that
    /// copied it still holds it (with its formatting).
    fn offer(&self, offer: Offer, state: &mut State) {
        let from_page = state
            .copied
            .as_ref()
            .filter(|(_, contents)| contents.text == offer.text);
        let held = state
            .held
            .as_ref()
            .is_some_and(|held| held.text == offer.text);
        let page_holds = from_page.is_some_and(|(owner, _)| *owner == state.owner);
        if !held && !page_holds {
            let contents = from_page
                .map(|(_, contents)| contents.clone())
                .unwrap_or(Contents {
                    text: offer.text,
                    html: None,
                });
            let owned = self
                .conn
                .set_selection_owner(self.window, self.clipboard, x11rb::CURRENT_TIME)
                .ok()
                .and_then(|_| {
                    self.conn
                        .get_selection_owner(self.clipboard)
                        .ok()?
                        .reply()
                        .ok()
                })
                .is_some_and(|reply| reply.owner == self.window);
            if owned {
                state.owner = self.window;
                state.held = Some(contents);
            }
        }
        let _ = offer.done.send(());
    }

    /// Answers a client (Chromium) asking for the clipboard while this
    /// thread holds it.
    fn answer(&self, request: &SelectionRequestEvent, state: &State) {
        // Old clients name no property: the target names it.
        let property = if request.property == x11rb::NONE {
            request.target
        } else {
            request.property
        };
        let held = state
            .held
            .as_ref()
            .filter(|_| request.selection == self.clipboard);
        let texts = [
            self.utf8,
            self.text,
            self.plain,
            self.plain_utf8,
            u32::from(AtomEnum::STRING),
        ];
        let answered = held.and_then(|held| {
            if request.target == self.targets {
                let mut targets = vec![self.targets];
                targets.extend(texts);
                if held.html.is_some() {
                    targets.push(self.html);
                }
                self.conn
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::ATOM,
                        &targets,
                    )
                    .ok()
            } else if texts.contains(&request.target) {
                let kind = if request.target == self.text {
                    self.utf8
                } else {
                    request.target
                };
                self.conn
                    .change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        kind,
                        held.text.as_bytes(),
                    )
                    .ok()
            } else if request.target == self.html {
                let html = held.html.as_ref()?;
                self.conn
                    .change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        self.html,
                        html,
                    )
                    .ok()
            } else {
                None
            }
        });
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if answered.is_some() {
                property
            } else {
                x11rb::NONE
            },
        };
        let _ = self
            .conn
            .send_event(false, request.requestor, EventMask::NO_EVENT, notify);
    }
}

#[derive(Default)]
struct State {
    /// Who holds the X11 clipboard.
    owner: Window,
    /// What this thread holds it with.
    held: Option<Contents>,
    /// What a page (its X11 window) last copied.
    copied: Option<(Window, Contents)>,
    /// A read under way, of what the owner holds.
    reading: Option<Reading>,
}

/// The text and HTML asked of a new owner: `None` until each answer comes,
/// then `Some(None)` if it had none.
struct Reading {
    owner: Window,
    text: Option<Option<Vec<u8>>>,
    html: Option<Option<Vec<u8>>>,
}

impl Reading {
    fn new(owner: Window) -> Self {
        Self {
            owner,
            text: None,
            html: None,
        }
    }
}
