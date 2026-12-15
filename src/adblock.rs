//! Ad and tracker blocking, with Brave's adblock-rust engine and the filter
//! lists uBlock Origin turns on by default.
//!
//! - Requests: every request a page makes (its service workers' too) is
//!   checked before it goes out, and cancelled if a filter blocks it. The
//!   check runs on CEF's IO thread, through the request context every tab
//!   uses ([`request_context`]). Navigations are never blocked, but filters
//!   that strip tracking parameters (`$removeparam`) still apply to them: a
//!   page loads again from the clean address. Changing the address of a
//!   page's request as it goes out left some pages blank (YouTube videos
//!   for a signed-in user, whose service worker handles their loads).
//! - Elements: when a frame starts loading, a script hides what the lists
//!   name for that site ([`on_load_start`]). With the lists' generic rules
//!   on (`Toggle::GenericHiding`, off unless turned on), which name ads by
//!   their look on any site, it hides what those name too, and reports the
//!   classes and ids that appear on the page, through the console
//!   ([`on_console_message`]), to hide those that generic rules name
//!   (`##.ad-banner`).
//!
//! The lists are downloaded to `$XDG_CACHE_HOME/brwsr/adblock`, and again
//! when they say they expire. The engine built from them is saved there too,
//! so starting doesn't parse them again. Until it's loaded (on the very first
//! start: until the lists are downloaded), nothing is blocked.
//!
//! Not supported yet: scriptlets (`##+js(...)`) and `$redirect` resources,
//! which need uBlock Origin's resource files; procedural filters other than
//! plain CSS selectors (`:has-text(...)`, ...); turning blocking off per site.
//!
//! The settings turn blocking off and on, at once ([`Toggle::AdBlock`]);
//! `BRWSR_NO_ADBLOCK=1` turns it all off, lists included.
//!
//! The same request context strips cookies from third-party ad requests and
//! marks requests with Global Privacy Control, blocking or not (see
//! privacy.rs).

use ::adblock::{
    Engine, FilterSet,
    cosmetic_filter_cache::{ProceduralOrActionFilter, UrlSpecificResources},
    filters::cosmetic::{CosmeticFilterAction, CosmeticFilterOperator},
    lists::{FilterFormat, ParseOptions},
    request::Request as Check,
};
use crate::{
    privacy::Page,
    settings::{self, Toggle},
};
use cef::*;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

struct List {
    /// Its file in the cache directory.
    file: &'static str,
    url: &'static str,
    format: FilterFormat,
}

/// uBlock Origin's default lists. Its own lists come pre-processed
/// (`.min.txt`: `!#include`s resolved).
const LISTS: &[List] = &[
    List {
        file: "ublock-filters.txt",
        url: "https://ublockorigin.github.io/uAssets/filters/filters.min.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "ublock-badware.txt",
        url: "https://ublockorigin.github.io/uAssets/filters/badware.min.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "ublock-privacy.txt",
        url: "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "ublock-quick-fixes.txt",
        url: "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "ublock-unbreak.txt",
        url: "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "easylist.txt",
        url: "https://easylist.to/easylist/easylist.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "easyprivacy.txt",
        url: "https://easylist.to/easylist/easyprivacy.txt",
        format: FilterFormat::Standard,
    },
    List {
        file: "peter-lowe.txt",
        url: "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=hosts&showintro=1&mimetype=plaintext",
        format: FilterFormat::Hosts,
    },
];

/// How often to look for lists that expired.
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a list that doesn't say (`! Expires: ...`) stays current.
const DEFAULT_EXPIRY: Duration = Duration::from_secs(4 * 24 * 60 * 60);
/// Starts the page script's messages on the console.
const MARKER: &str = "\u{1}brwsr-adblock:";

/// The engine in use; replaced whole when the lists change.
static ENGINE: RwLock<Option<Arc<Blocker>>> = RwLock::new(None);

/// Bumped as engines install: cosmetic rules cached per engine
/// (see `cached_rules`) rebuild when it moves.
static ENGINE_GENERATION: AtomicU64 = AtomicU64::new(0);

fn engine_generation() -> u64 {
    ENGINE_GENERATION.load(Ordering::Relaxed)
}

/// An engine, and the selectors of its generic hiding rules that aren't
/// by class or id, which it gives every site that doesn't exempt itself
/// (`UrlSpecificResources::hide_selectors`) and which are left out unless
/// `Toggle::GenericHiding` is on. Those by class or id are found from the
/// classes and ids a page reports (`on_console_message`).
struct Blocker {
    engine: Engine,
    generic: HashSet<String>,
}

impl Blocker {
    fn new(engine: Engine) -> Blocker {
        // A site no list names, which gets only the generic rules.
        let generic = engine.url_cosmetic_resources("https://generic.invalid/").hide_selectors;
        Blocker { engine, generic }
    }
}

impl std::ops::Deref for Blocker {
    type Target = Engine;

    fn deref(&self) -> &Engine {
        &self.engine
    }
}

/// The engine, while blocking is on.
fn engine() -> Option<Arc<Blocker>> {
    installed().filter(|_| settings::live(Toggle::AdBlock))
}

fn installed() -> Option<Arc<Blocker>> {
    ENGINE.read().ok()?.clone()
}

fn enabled() -> bool {
    std::env::var_os("BRWSR_NO_ADBLOCK").is_none()
}

/// Loads the saved engine, then keeps the lists (and the engine) up to date,
/// on a thread of its own.
pub fn start() {
    if !enabled() {
        return;
    }
    let dir = cache_dir();
    let _ = std::thread::Builder::new()
        .name("adblock".into())
        .spawn(move || keep_up_to_date(&dir));
}

fn keep_up_to_date(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let saved = dir.join("engine.dat");
    if let Some(engine) = load_engine(&saved) {
        install(engine);
    }
    loop {
        let downloaded = refresh_lists(dir);
        // Also rebuilds when a download landed but the engine wasn't saved.
        let lists_newer = LISTS
            .iter()
            .filter_map(|list| modified(&dir.join(list.file)))
            .max()
            .is_some_and(|newest| modified(&saved).is_none_or(|saved| newest > saved));
        if (installed().is_none() || downloaded || lists_newer)
            && let Some(engine) = build_engine(dir)
        {
            save_engine(&engine, &saved);
            install(engine);
        }
        std::thread::sleep(CHECK_EVERY);
    }
}

fn install(engine: Engine) {
    let blocker = Arc::new(Blocker::new(engine));
    if let Ok(mut slot) = ENGINE.write() {
        *slot = Some(blocker);
    }
    ENGINE_GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// `$XDG_CACHE_HOME/brwsr/adblock`, or `~/.cache/brwsr/adblock`.
fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join(crate::APP_ID)
        .join("adblock")
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Downloads the lists that are missing or expired. Returns whether any
/// was. A list that fails to download stays as it was, until the next try.
fn refresh_lists(dir: &Path) -> bool {
    let mut downloaded = false;
    for list in LISTS {
        let path = dir.join(list.file);
        let current = std::fs::read_to_string(&path).ok().is_some_and(|text| {
            modified(&path)
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age < expiry(&text))
        });
        if current {
            continue;
        }
        match download(list.url) {
            Ok(text) if text.lines().nth(10).is_some() => {
                let partial = path.with_extension("part");
                if std::fs::write(&partial, text).is_ok()
                    && std::fs::rename(&partial, &path).is_ok()
                {
                    downloaded = true;
                }
            }
            Ok(_) => eprintln!("adblock: {} came back (nearly) empty", list.url),
            Err(error) => eprintln!("adblock: couldn't download {}: {error}", list.url),
        }
    }
    downloaded
}

fn download(url: &str) -> Result<String, ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    agent
        .get(url)
        .call()?
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
}

/// How long a list stays current, from its `! Expires: 4 days` header.
fn expiry(list: &str) -> Duration {
    list.lines()
        .take(50)
        .find_map(|line| {
            let value = line.strip_prefix("! Expires:")?.trim();
            let mut words = value.split_whitespace();
            let count: u64 = words.next()?.parse().ok()?;
            let unit = match words.next()? {
                unit if unit.starts_with("hour") => 60 * 60,
                unit if unit.starts_with("day") => 24 * 60 * 60,
                _ => return None,
            };
            Some(Duration::from_secs(count * unit))
        })
        .filter(|expiry| !expiry.is_zero())
        .unwrap_or(DEFAULT_EXPIRY)
}

fn build_engine(dir: &Path) -> Option<Engine> {
    let mut set = FilterSet::new(false);
    let mut lists = 0;
    for list in LISTS {
        if let Ok(text) = std::fs::read_to_string(dir.join(list.file)) {
            let options = ParseOptions {
                format: list.format,
                ..Default::default()
            };
            set.add_filter_list(text, options);
            lists += 1;
        }
    }
    if lists == 0 {
        return None;
    }
    Some(Engine::new_with_filter_set(set))
}

fn load_engine(path: &Path) -> Option<Engine> {
    let bytes = std::fs::read(path).ok()?;
    let mut engine = Engine::default();
    // Fails for an engine saved by another version of adblock-rust; it's
    // then built again from the lists.
    engine.deserialize(&bytes).ok()?;
    Some(engine)
}

fn save_engine(engine: &Engine, path: &Path) {
    let partial = path.with_extension("part");
    if std::fs::write(&partial, engine.serialize()).is_ok() {
        let _ = std::fs::rename(&partial, path);
    }
}

fn string(value: &CefStringUserfree) -> String {
    CefString::from(value).to_string()
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// What to do with a request.
#[derive(Debug, PartialEq)]
enum Verdict {
    Allow,
    Block,
    /// Load this URL instead (tracking parameters removed).
    Rewrite(String),
}

/// `kind` is adblock-rust's name for the request type; `None` for a page
/// navigation, which is never blocked.
fn verdict(engine: &Engine, url: &str, source: &str, kind: Option<&str>, method: &str) -> Verdict {
    let Ok(check) = Check::new(url, source, kind.unwrap_or("document"), method) else {
        return Verdict::Allow;
    };
    let result = engine.check_network_request(&check);
    if kind.is_some() && result.should_block() {
        Verdict::Block
    } else if let Some(rewritten) = result.rewritten_url.filter(|rewritten| rewritten != url) {
        Verdict::Rewrite(rewritten)
    } else {
        Verdict::Allow
    }
}

/// adblock-rust's name for a CEF resource type; `None` for a page
/// navigation.
fn request_kind(kind: ResourceType) -> Option<&'static str> {
    Some(match kind {
        ResourceType::MAIN_FRAME | ResourceType::NAVIGATION_PRELOAD_MAIN_FRAME => return None,
        ResourceType::SUB_FRAME | ResourceType::NAVIGATION_PRELOAD_SUB_FRAME => "sub_frame",
        ResourceType::STYLESHEET => "stylesheet",
        ResourceType::SCRIPT
        | ResourceType::WORKER
        | ResourceType::SHARED_WORKER
        | ResourceType::SERVICE_WORKER => "script",
        ResourceType::IMAGE | ResourceType::FAVICON => "image",
        ResourceType::FONT_RESOURCE => "font",
        ResourceType::OBJECT | ResourceType::PLUGIN_RESOURCE => "object",
        ResourceType::MEDIA => "media",
        ResourceType::XHR => "xmlhttprequest",
        ResourceType::PING => "ping",
        ResourceType::CSP_REPORT => "csp_report",
        _ => "other",
    })
}

wrap_resource_request_handler! {
    struct BlockRequest;

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            ReturnValue::CANCEL
        }
    }
}

// A request that goes out changed: to a clean address (tracking parameters
// removed), marked with Global Privacy Control, without cookies.
wrap_resource_request_handler! {
    struct ChangeRequest {
        url: Option<String>,
        gpc: bool,
        no_cookies: bool,
    }

    impl ResourceRequestHandler {
        fn cookie_access_filter(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<CookieAccessFilter> {
            self.no_cookies.then(crate::privacy::NoCookies::new)
        }

        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            if let Some(request) = request {
                if let Some(url) = &self.url {
                    request.set_url(Some(&url.as_str().into()));
                }
                if self.gpc {
                    crate::privacy::mark(request);
                }
            }
            ReturnValue::CONTINUE
        }
    }
}

// A page's request with tracking parameters: cancelled, and the page loaded
// again from the clean address.
wrap_resource_request_handler! {
    struct ReloadClean {
        url: String,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            match frame {
                // CEF takes the load to its UI thread.
                Some(frame) => {
                    frame.load_url(Some(&self.url.as_str().into()));
                    ReturnValue::CANCEL
                }
                None => ReturnValue::CONTINUE,
            }
        }
    }
}

wrap_request_context_handler! {
    struct RequestChecker;

    impl RequestContextHandler {
        // Called on CEF's IO thread, for every request.
        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            let request = request?;
            let url = string(&request.url());
            if !is_web(&url) {
                return None;
            }
            let kind = request_kind(request.resource_type());
            // Requests count as from the tab's page (like Brave), else from
            // whoever made them (a service worker's site).
            let (page, page_site, page_skipped) = page_for(browser, request_initiator);
            // A navigation's site is where it goes: `page` is still the
            // one it leaves.
            let (source, site_skipped) = match kind {
                None => (url.as_str(), skipped(&url)),
                Some(_) => (page.as_ref(), page_skipped),
            };
            let method = string(&request.method());
            let verdict = match engine() {
                Some(engine) if !site_skipped => verdict(&engine, &url, source, kind, &method),
                _ => Verdict::Allow,
            };
            let gpc = crate::privacy::gpc();
            let no_cookies = kind.is_some()
                && settings::live(Toggle::StripAdCookies)
                && page_site.as_ref().is_some_and(|page| {
                    url::Url::parse(&url).is_ok_and(|parsed| crate::privacy::strips_cookies_url(&parsed, page))
                });
            match verdict {
                Verdict::Block => Some(BlockRequest::new()),
                // Loading a page again would drop a form's data.
                Verdict::Rewrite(url) if kind.is_none() && method.eq_ignore_ascii_case("get") => {
                    Some(ReloadClean::new(url))
                }
                Verdict::Rewrite(url) => Some(ChangeRequest::new(Some(url), gpc, no_cookies)),
                Verdict::Allow if gpc || no_cookies => Some(ChangeRequest::new(None, gpc, no_cookies)),
                Verdict::Allow => None,
            }
        }
    }
}

thread_local! {
    static CONTEXT: RefCell<Option<RequestContext>> = const { RefCell::new(None) };
    /// Each tab's page as worked out for its requests: a page makes its
    /// requests many in a row, which needn't each read its address from
    /// CEF, parse it, and look its site up. Keyed by browser id, as
    /// tabs interleave their requests.
    static PAGES: RefCell<HashMap<i32, PageEntry>> = RefCell::new(HashMap::new());
    /// Whether ad blocking is off for a page, by its address and the
    /// settings' generation.
    static SKIPPED: RefCell<HashMap<(String, u64), bool>> = RefCell::new(HashMap::new());
}

struct PageEntry {
    url: Rc<str>,
    page: Option<Rc<Page>>,
    skipped: bool,
    /// The settings' generation `skipped` was worked out at: the site's
    /// ad block button changes it and reloads the same address, whose
    /// requests must not keep the old mark.
    generation: u64,
}

/// A tab's cached page, if still good: the tab's main frame still shows
/// it (`shows`) and the settings haven't changed since.
fn cached_page(
    pages: &HashMap<i32, PageEntry>,
    id: i32,
    generation: u64,
    shows: impl FnOnce(&str) -> bool,
) -> Option<(Rc<str>, Option<Rc<Page>>, bool)> {
    let entry = pages.get(&id)?;
    (entry.generation == generation && shows(&entry.url)).then(|| (entry.url.clone(), entry.page.clone(), entry.skipped))
}

/// How many tabs' pages are kept; forgotten all at once beyond.
const PAGES_KEPT: usize = 64;
/// How many pages' skipped marks are kept; forgotten all at once beyond.
const SKIPPED_KEPT: usize = 256;

/// Whether `value` is `text`, without allocating `value` as a string.
fn cef_str_eq(value: &CefStringUserfree, text: &str) -> bool {
    CefString::from(value).as_slice().is_some_and(|slice| slice.iter().copied().eq(text.encode_utf16()))
}

/// The tab's page for a request: its address, its parsed page, and
/// whether ad blocking is off for its site. From the cache when the
/// tab's main frame still shows that page.
fn page_for(browser: Option<&mut Browser>, initiator: Option<&CefString>) -> (Rc<str>, Option<Rc<Page>>, bool) {
    let browser_id = browser.as_deref().map(|browser| browser.identifier());
    // Read before the settings are: a change meanwhile leaves the entry
    // older than the settings, so it's worked out again next time.
    let generation = settings::generation();
    if let Some(id) = browser_id {
        let hit = PAGES.with_borrow(|pages| {
            cached_page(pages, id, generation, |url| {
                browser.as_deref().and_then(|browser| browser.main_frame()).is_some_and(|frame| cef_str_eq(&frame.url(), url))
            })
        });
        if let Some(hit) = hit {
            return hit;
        }
    }
    let url: Rc<str> = browser
        .and_then(|browser| browser.main_frame())
        .map(|frame| string(&frame.url()))
        .filter(|url| is_web(url))
        .or_else(|| initiator.map(|origin| origin.to_string()))
        .unwrap_or_default()
        .into();
    let page = Page::new(&url).map(Rc::new);
    let skipped = page.as_ref().is_some_and(|page| settings::ad_block_skips(page.host()));
    if let Some(id) = browser_id {
        PAGES.with_borrow_mut(|pages| {
            if pages.len() >= PAGES_KEPT {
                pages.clear();
            }
            pages.insert(id, PageEntry { url: url.clone(), page: page.clone(), skipped, generation });
        });
    }
    (url, page, skipped)
}

/// The request context for tabs: the global one (same profile, cookies and
/// cache), with requests checked against the lists, and changed as the
/// settings say (see privacy.rs). Call on CEF's UI thread.
pub fn request_context() -> Option<RequestContext> {
    CONTEXT.with_borrow_mut(|context| {
        if context.is_none() {
            *context = request_context_get_global_context().and_then(|mut global| {
                let mut checker = RequestChecker::new();
                request_context_cef_create_context_shared(Some(&mut global), Some(&mut checker))
            });
        }
        context.clone()
    })
}

/// Lets go of the request context. CEF's UI thread runs until every request
/// context is gone, so call this on it before shutting CEF down.
pub fn release_context() {
    let _ = CONTEXT.try_with(|context| context.borrow_mut().take());
}

/// The script for a page (or frame) that starts loading: hides what the
/// lists name for it, and watches it for generic hiding rules. Takes
/// `(marker, frame, actions, generic, css)`.
const PAGE_SCRIPT: &str = r#"(marker, frame, actions, generic, css) => {
  const key = Symbol.for(marker);
  if (window[key]) return;
  const send = console.debug.bind(console);
  const style = document.createElement('style');
  style.textContent = css;
  // The rules generic ones name, added as the page reports classes and
  // ids: in a sheet of their own, a rule at a time, rather than appended
  // to the site's, which the page then parsed whole again each time (37 kB
  // on The Verge). Kept, to put back if the page drops the sheet.
  const more = document.createElement('style');
  const rules = [];
  const insert = (list) => {
    const sheet = more.sheet;
    // One that doesn't parse voids only itself.
    if (sheet) for (const rule of list) try { sheet.insertRule(rule, sheet.cssRules.length); } catch (_) {}
  };
  const attach = () => {
    const parent = document.head || document.documentElement;
    if (!parent) return false;
    if (style.parentNode !== parent) parent.appendChild(style);
    if (rules.length && more.parentNode !== parent) {
      parent.appendChild(more);
      insert(rules);
    }
    return true;
  };
  window[key] = {
    add(list) {
      for (const rule of list) rules.push(rule);
      if (more.parentNode === (document.head || document.documentElement)) insert(list);
      else attach();
    },
  };
  const seenIds = new Set(), seenClasses = new Set();
  let classes = [], ids = [];
  const collect = (el) => {
    const id = el.id;
    if (id && !seenIds.has(id)) { seenIds.add(id); ids.push(id); }
    const list = el.classList;
    if (list) for (let i = 0; i < list.length; i++) {
      const name = list[i];
      if (!seenClasses.has(name)) { seenClasses.add(name); classes.push(name); }
    }
  };
  const scan = (root) => {
    collect(root);
    for (const el of root.querySelectorAll('[id],[class]')) collect(el);
  };
  const act = () => {
    for (const [selector, action, arg] of actions) {
      let found = [];
      try { found = document.querySelectorAll(selector); } catch (_) {}
      for (const el of found) {
        if (action === 'remove') el.remove();
        else if (action === 'remove-attr') el.removeAttribute(arg);
        else if (action === 'remove-class') el.classList.remove(arg);
      }
    }
  };
  // What changed since the last update: elements added, scanned with all
  // they hold, and elements whose class or id changed. Scanned in the
  // update rather than as the page adds them, and an element inside one
  // added at the same time only once: on a page building thousands of
  // elements (headless Chrome 159, 2026-12-13), the collector added 17% to
  // the page's time scanning at once, 9% this way.
  let added = [], changed = [];
  const scanAdded = () => {
    const nodes = new Set(added);
    added = [];
    for (const node of nodes) {
      if (!node.isConnected) continue;
      let inside = false;
      for (let up = node.parentElement; up && !inside; up = up.parentElement) inside = nodes.has(up);
      if (!inside) scan(node);
    }
    for (const el of changed) collect(el);
    changed = [];
  };
  let pending = false;
  const update = () => {
    pending = false;
    if (added.length || changed.length) scanAdded();
    const attached = attach();
    if (actions.length) act();
    if (classes.length || ids.length) {
      send(marker + JSON.stringify({ frame, classes, ids }));
      classes = [];
      ids = [];
    }
    if (attached && !generic && !actions.length) observer.disconnect();
  };
  const observer = new MutationObserver((records) => {
    if (generic) {
      for (const record of records) {
        if (record.type === 'attributes') changed.push(record.target);
        else for (const node of record.addedNodes) if (node.nodeType === 1) added.push(node);
      }
    }
    if (!pending) { pending = true; setTimeout(update, 50); }
  });
  observer.observe(document, generic
    ? { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'id'] }
    : { childList: true, subtree: true });
  if (generic && document.documentElement) scan(document.documentElement);
  update();
}"#;

/// A rule hiding what `selector` matches. One rule per selector: a selector
/// the browser doesn't understand (like uBlock Origin's `:has-text(...)`)
/// voids only its own rule. Selectors with braces are skipped: they'd
/// write rules of their own.
fn hide(selector: &str) -> String {
    if selector.contains(['{', '}']) {
        return String::new();
    }
    format!("{selector}{{display:none!important}}\n")
}

/// What to do on a page: CSS for what can be done in CSS, and the actions
/// (remove an element, an attribute or a class) the script has to do.
fn page_rules(resources: &UrlSpecificResources) -> (String, Vec<[String; 3]>) {
    let mut css: String = resources.hide_selectors.iter().map(|s| hide(s)).collect();
    let mut actions = Vec::new();
    for json in &resources.procedural_actions {
        let Ok(filter) = serde_json::from_str::<ProceduralOrActionFilter>(json) else {
            continue;
        };
        // Operators like `:upward()` need uBlock Origin's procedural engine;
        // plain selectors don't.
        let [CosmeticFilterOperator::CssSelector(selector)] = filter.selector.as_slice() else {
            continue;
        };
        let selector = selector.clone();
        match filter.action {
            None => css += &hide(&selector),
            Some(CosmeticFilterAction::Style(style)) => css += &format!("{selector}{{{style}}}\n"),
            Some(CosmeticFilterAction::Remove) => {
                actions.push([selector, "remove".into(), String::new()])
            }
            Some(CosmeticFilterAction::RemoveAttr(name)) => {
                actions.push([selector, "remove-attr".into(), name])
            }
            Some(CosmeticFilterAction::RemoveClass(name)) => {
                actions.push([selector, "remove-class".into(), name])
            }
        }
    }
    (css, actions)
}

fn json(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
}

/// Whether blocking is off for `page`'s site, in the settings: worked
/// out once per page and settings generation (see `SKIPPED`).
fn skipped(page: &str) -> bool {
    let key = (page.to_string(), settings::generation());
    SKIPPED.with_borrow_mut(|skipped| {
        if let Some(skipped) = skipped.get(&key) {
            return *skipped;
        }
        let off = url::Url::parse(page)
            .ok()
            .and_then(|page| page.host_str().map(settings::ad_block_skips))
            .unwrap_or(false);
        if skipped.len() >= SKIPPED_KEPT {
            skipped.clear();
        }
        skipped.insert(key, off);
        off
    })
}

/// What the lists say to do on a page, built once per address (see
/// `cached_rules`).
struct CachedRules {
    css: String,
    actions: Vec<[String; 3]>,
    generic: bool,
    exceptions: HashSet<String>,
    injected: String,
}

/// How many addresses' rules are kept; forgotten all at once beyond.
const RULES_KEPT: usize = 256;

thread_local! {
    /// Cosmetic rules by address, engine, and settings generation:
    /// a tab's many frames (and tabs on one site) share a site's rules,
    /// and working them out per frame took the lookup and the string
    /// building each time.
    static RULES: RefCell<HashMap<(String, u64, u64), Rc<CachedRules>>> = RefCell::new(HashMap::new());
}

/// `url`'s cosmetic rules from `engine`, built if this engine and
/// settings have not built them for it.
fn cached_rules(engine: &Blocker, url: &str) -> Rc<CachedRules> {
    let key = (url.to_string(), engine_generation(), settings::generation());
    let hit = RULES.with_borrow(|rules| rules.get(&key).cloned());
    if let Some(rules) = hit {
        return rules;
    }
    let (mut resources, generic) = resources(engine, url, settings::live(Toggle::GenericHiding));
    let (css, actions) = page_rules(&resources);
    let rules = Rc::new(CachedRules {
        css,
        actions,
        generic,
        exceptions: std::mem::take(&mut resources.exceptions),
        injected: resources.injected_script,
    });
    RULES.with_borrow_mut(|cache| {
        if cache.len() >= RULES_KEPT {
            cache.clear();
        }
        cache.insert(key, rules.clone());
    });
    rules
}

/// What the lists say to do on `url`, and whether to look for what their
/// generic rules name by class or id there: only with `generic_hiding`, and
/// where the site doesn't exempt itself.
fn resources(blocker: &Blocker, url: &str, generic_hiding: bool) -> (UrlSpecificResources, bool) {
    let mut resources = blocker.url_cosmetic_resources(url);
    let generic = !resources.generichide && generic_hiding;
    if !resources.generichide && !generic {
        resources.hide_selectors.retain(|selector| !blocker.generic.contains(selector));
    }
    (resources, generic)
}

/// The script that hides what the lists say to on the page `frame` started
/// loading, at `url`. For `client::LoadScripts`.
pub fn load_script(frame: &mut Frame, url: &str) -> Option<String> {
    let engine = engine()?;
    if !is_web(url) {
        return None;
    }
    // The tab's page, which a frame inside it counts as, as its requests do.
    let page = frame
        .browser()
        .and_then(|browser| browser.main_frame())
        .map_or_else(|| url.to_string(), |main| string(&main.url()));
    if skipped(&page) {
        return None;
    }
    let rules = cached_rules(&engine, url);
    let mut script = rules.injected.clone();
    if !rules.css.is_empty() || !rules.actions.is_empty() || rules.generic {
        let id = string(&frame.identifier());
        if rules.generic {
            let _ = keep_exceptions(&id, rules.exceptions.clone());
        }
        let generic = rules.generic;
        script += &format!(
            "\n({PAGE_SCRIPT})({}, {}, {}, {generic}, {});\n",
            json(MARKER),
            json(id),
            json(&rules.actions),
            json(&rules.css),
        );
    }
    (!script.is_empty()).then_some(script)
}

/// Answers the page script: hides the elements generic rules name, among
/// the classes and ids it reports. Returns whether `message` was the
/// script's (and so shouldn't be logged). Call from `on_console_message`.
pub fn on_console_message(browser: &mut Browser, message: &str) -> bool {
    let Some(report) = message.strip_prefix(MARKER) else {
        return false;
    };
    let (Some(engine), Ok(report)) = (engine(), serde_json::from_str::<serde_json::Value>(report))
    else {
        return true;
    };
    let names = |key: &str| {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_string))
            .collect::<Vec<_>>()
    };
    let Some(mut frame) = report["frame"]
        .as_str()
        .and_then(|id| browser.frame_by_identifier(Some(&id.into())))
    else {
        return true;
    };
    let exceptions = exceptions(&engine, &mut frame);
    let selectors = engine.hidden_class_id_selectors(names("classes"), names("ids"), &exceptions);
    let rules: Vec<String> = selectors.iter().map(|s| hide(s)).filter(|rule| !rule.is_empty()).collect();
    if !rules.is_empty() {
        let script = format!("window[Symbol.for({})]?.add({})", json(MARKER), json(rules));
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }
    true
}

thread_local! {
    /// The selectors a frame's site unhides, by frame id, from when its
    /// page started loading with generic rules: a report needs them, and
    /// working them out again for each (`url_cosmetic_resources`) took 20
    /// to 130 µs, on CEF's UI thread, which also passes pages their input.
    /// A frame's site stays the frame's until it loads another page, which
    /// sets them again.
    static EXCEPTIONS: RefCell<HashMap<String, Arc<HashSet<String>>>> = RefCell::new(HashMap::new());
}

/// How many frames' `EXCEPTIONS` are kept; forgotten all at once beyond,
/// and worked out again for a frame that reports after.
const EXCEPTIONS_KEPT: usize = 256;

fn keep_exceptions(frame: &str, exceptions: HashSet<String>) -> Arc<HashSet<String>> {
    let exceptions = Arc::new(exceptions);
    EXCEPTIONS.with_borrow_mut(|kept| {
        if kept.len() >= EXCEPTIONS_KEPT {
            kept.clear();
        }
        kept.insert(frame.to_string(), exceptions.clone());
    });
    exceptions
}

fn exceptions(engine: &Engine, frame: &mut Frame) -> Arc<HashSet<String>> {
    let id = string(&frame.identifier());
    EXCEPTIONS.with_borrow(|kept| kept.get(&id).cloned()).unwrap_or_else(|| {
        keep_exceptions(&id, engine.url_cosmetic_resources(&string(&frame.url())).exceptions)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Engine, FilterSet, ParseOptions, Verdict, build_engine, expiry, load_engine, page_rules,
        refresh_lists, save_engine, verdict,
    };
    use std::time::{Duration, Instant};

    fn engine(rules: &str) -> Engine {
        let mut set = FilterSet::new(false);
        set.add_filter_list(rules.into(), ParseOptions::default());
        Engine::new_with_filter_set(set)
    }

    #[test]
    fn a_settings_change_drops_the_cached_page() {
        use super::{PageEntry, cached_page};
        use std::{collections::HashMap, rc::Rc};
        let url: Rc<str> = "https://news.example/".into();
        let mut pages = HashMap::new();
        pages.insert(1, PageEntry { url: url.clone(), page: None, skipped: false, generation: 5 });
        let shows = |shown: &str| shown == "https://news.example/";
        assert_eq!(cached_page(&pages, 1, 5, shows).map(|(_, _, skipped)| skipped), Some(false));
        // The site's button turned blocking off and reloaded the same
        // address: its requests work the mark out again.
        assert!(cached_page(&pages, 1, 6, shows).is_none());
        // Another page in the tab, or another tab.
        assert!(cached_page(&pages, 1, 5, |shown| shown == "https://other.example/").is_none());
        assert!(cached_page(&pages, 2, 5, shows).is_none());
    }

    #[test]
    fn reads_list_expiry() {
        let hours = "[Adblock Plus 2.0]\n! Title: x\n! Expires: 12 hours\n";
        assert_eq!(expiry(hours), Duration::from_secs(12 * 60 * 60));
        let days = "! Expires: 4 days (update frequency)\n";
        assert_eq!(expiry(days), Duration::from_secs(4 * 24 * 60 * 60));
        assert_eq!(expiry("! no header\n"), super::DEFAULT_EXPIRY);
    }

    #[test]
    fn blocks_requests_but_not_navigations() {
        let engine = engine("||ads.example^\n@@||ads.example/allowed.js\n");
        let page = "https://news.example/";
        let check = |url, kind| verdict(&engine, url, page, kind, "get");
        assert_eq!(
            check("https://ads.example/a.js", Some("script")),
            Verdict::Block
        );
        assert_eq!(
            check("https://ads.example/allowed.js", Some("script")),
            Verdict::Allow
        );
        assert_eq!(
            check("https://cdn.example/a.js", Some("script")),
            Verdict::Allow
        );
        assert_eq!(check("https://ads.example/", None), Verdict::Allow);
    }

    #[test]
    fn strips_tracking_parameters() {
        let engine = engine("*$removeparam=utm_source\n");
        let url = "https://news.example/story?id=1&utm_source=feed";
        assert_eq!(
            verdict(&engine, url, url, None, "get"),
            Verdict::Rewrite("https://news.example/story?id=1".into())
        );
    }

    #[test]
    fn turns_site_rules_into_css_and_actions() {
        let engine = engine(
            "news.example##.sponsored\n\
             news.example##.banner:style(height: 0)\n\
             news.example##.popup:remove()\n\
             news.example##.teaser:has-text(Advertisement)\n",
        );
        let resources = engine.url_cosmetic_resources("https://news.example/");
        let (css, actions) = page_rules(&resources);
        assert!(css.contains(".sponsored{display:none!important}"), "{css}");
        assert!(css.contains(".banner{height: 0}"), "{css}");
        assert_eq!(
            actions,
            [[".popup".to_string(), "remove".into(), String::new()]]
        );
        // Procedural selectors come as hide selectors: a rule of their own,
        // which the browser ignores.
        assert!(
            css.lines()
                .any(|rule| rule == ".teaser:has-text(Advertisement){display:none!important}"),
            "{css}"
        );
    }

    #[test]
    fn skips_selectors_that_would_write_rules() {
        let engine = engine("news.example##div}body{display:none\n");
        let resources = engine.url_cosmetic_resources("https://news.example/");
        let (css, _) = page_rules(&resources);
        assert!(!css.contains("body"), "{css}");
    }

    /// Downloads the real lists (needs the network):
    /// `cargo test --release adblock -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_lists_block_common_ads() {
        let dir = std::env::temp_dir().join(format!("brwsr-adblock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(refresh_lists(&dir));
        let started = Instant::now();
        let engine = build_engine(&dir).unwrap();
        let built = started.elapsed();
        let saved = dir.join("engine.dat");
        save_engine(&engine, &saved);
        let started = Instant::now();
        let engine = load_engine(&saved).unwrap();
        eprintln!(
            "built in {built:.1?}, loaded in {:.1?}, {} MB saved",
            started.elapsed(),
            std::fs::metadata(&saved).unwrap().len() / 1_000_000
        );
        let page = "https://www.theverge.com/";
        for url in [
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://securepubads.g.doubleclick.net/tag/js/gpt.js",
            "https://www.googletagmanager.com/gtm.js?id=GTM-1234",
            "https://static.criteo.net/js/ld/publishertag.js",
        ] {
            let verdict = verdict(&engine, url, page, Some("script"), "get");
            assert_eq!(verdict, Verdict::Block, "{url}");
        }
        let own = "https://www.theverge.com/_next/static/chunks/main.js";
        assert_eq!(
            verdict(&engine, own, page, Some("script"), "get"),
            Verdict::Allow
        );
        let resources = engine.url_cosmetic_resources(page);
        let (css, _) = page_rules(&resources);
        eprintln!(
            "{} hide selectors, {} kB of CSS for {page}",
            resources.hide_selectors.len(),
            css.len() / 1000
        );
        let generic = engine.hidden_class_id_selectors(
            ["ADBox", "story"],
            [] as [&str; 0],
            &resources.exceptions,
        );
        assert_eq!(generic, [".ADBox"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn leaves_generic_rules_out_unless_asked() {
        let blocker = super::Blocker::new(engine(
            "##[id^=\"div-gpt-ad\"]\n##.ad-banner\nnews.example##.site-ad\nnews.example#@#.ad-banner\n",
        ));
        let selectors = |generic_hiding| {
            let (resources, generic) = super::resources(&blocker, "https://news.example/", generic_hiding);
            let mut selectors: Vec<_> = resources.hide_selectors.into_iter().collect();
            selectors.sort();
            (selectors, generic)
        };
        assert_eq!(selectors(false), (vec![".site-ad".to_string()], false));
        assert_eq!(
            selectors(true),
            (vec![".site-ad".to_string(), "[id^=\"div-gpt-ad\"]".to_string()], true)
        );
        // A site's exception holds either way.
        let (resources, _) = super::resources(&blocker, "https://news.example/", true);
        assert!(blocker.hidden_class_id_selectors(["ad-banner"], [] as [&str; 0], &resources.exceptions).is_empty());
    }

    #[test]
    fn finds_generic_rules_by_class() {
        let engine = engine("##.ad-banner\n");
        let resources = engine.url_cosmetic_resources("https://news.example/");
        assert!(!resources.generichide);
        let selectors = engine.hidden_class_id_selectors(
            ["ad-banner", "story"],
            [] as [&str; 0],
            &resources.exceptions,
        );
        assert_eq!(selectors, [".ad-banner"]);
    }
}
