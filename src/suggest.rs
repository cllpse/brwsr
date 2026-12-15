//! What the smart search field suggests while typing, from history,
//! after Chromium's omnibox (its HistoryURL and HistoryQuick providers, and
//! the search provider's past searches):
//!
//! - The first row is what Enter does. Usually that's what was typed: a
//!   search, or the address if it looks like one. When what's typed starts a
//!   site's address, and that site was typed before or visited 4 times in
//!   the last 3 days, the field completes it inline (selected, so typing on
//!   replaces it) and the first row goes there. Right after a deletion
//!   nothing completes, so Backspace takes a completion away.
//! - Next are past searches that start with what's typed, then pages from
//!   history. Every word typed must start a word of a page's address or
//!   title (or, from 3 letters, appear anywhere in its host). Pages rank by
//!   where the words matched (the host's start counts most, then a word in
//!   the host, the title, the path) times their frecency: their latest 10
//!   visits, newer ones counting more, and typed visits 20 times as much.
//! - Search engines' result pages show as their searches, not as pages.
//! - A search engine's keyword before or after a search (`w Copenhagen`,
//!   `Copenhagen !w`) searches that engine once (see `engines.rs`): the
//!   first row says which.
//! - At most [`MAX_ROWS`]. Matched words are bold; in searches, the part
//!   not typed is.
//!
//! Before anything is typed, the field lists the sites visited most
//! ([`most_visited`]).

use crate::{engines::Searcher, library::Visited, pages};
use std::{
    collections::{HashMap, hash_map::Entry},
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};
use url::Url;

pub const MAX_ROWS: usize = 8;
/// Past searches shown at most, above pages.
const MAX_SEARCHES: usize = 3;
/// How much more a typed visit counts than a visit from a link.
const TYPED_WEIGHT: f32 = 20.;

const DAY: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Goes to what was typed, as an address.
    Address,
    /// Searches for what was typed.
    Search,
    /// A page from history.
    Page,
    /// A search from history.
    PastSearch,
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub kind: Kind,
    /// Where it goes.
    pub url: String,
    /// What the field shows while it's selected.
    pub fill: String,
    /// The row's text: a page's title, or its address where it has none;
    /// a search's terms; an address as typed.
    pub text: String,
    /// The bold parts of `text`, in order, not overlapping.
    pub bold: Vec<Range<usize>>,
    /// The history entries Shift+Delete removes.
    pub removes: Vec<String>,
    /// The engine a keyword search searches, where it isn't the field's own.
    pub engine: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Suggestions {
    pub rows: Vec<Suggestion>,
    /// What the field adds after what was typed, for the first row.
    pub completion: String,
}

/// History prepared for suggesting: each page folded once, and past
/// searches grouped once. Built once per history change (see `cached`)
/// instead of per keystroke: folding 10,000 entries took milliseconds
/// of allocation each keystroke. The frecency score is worked out per
/// query from the stored visit times, so it still ages.
pub struct Prepared {
    pages: Vec<PreparedPage>,
    searches: Vec<PastGroup>,
}

/// A page of Prepared, owned: its address and title folded once.
struct PreparedPage {
    url: String,
    shown: Folded,
    host_end: usize,
    title: Folded,
    typed: u32,
    visits: u32,
    last: u64,
    recent: Vec<u64>,
}

impl PreparedPage {
    fn new(entry: &Visited) -> Self {
        let shown = shown_url(&entry.url);
        let host_end = shown.find('/').unwrap_or(shown.len());
        Self {
            url: entry.url.clone(),
            shown: Folded::new(&shown),
            host_end,
            title: Folded::new(entry.title.trim()),
            typed: entry.typed,
            visits: entry.visits,
            last: entry.last,
            recent: entry.recent.clone(),
        }
    }
}

/// Past searches with the same terms, with what their frecency needs.
struct PastGroup {
    lower: String,
    terms: String,
    last: u64,
    urls: Vec<String>,
    visits: Vec<(u32, u32, u64, Vec<u64>)>,
}

/// Prepares `history` for suggesting with `searcher`: pages that
/// aren't searches, folded, and past searches grouped by their terms.
pub fn prepare(history: &[&Visited], searcher: &Searcher) -> Prepared {
    let mut pages = Vec::new();
    let mut searches: HashMap<String, PastGroup> = HashMap::new();
    for entry in history {
        match searcher.terms(&entry.url) {
            Some(terms) => {
                let key = terms.to_lowercase();
                let group = searches.entry(key.clone()).or_insert_with(|| PastGroup {
                    lower: key,
                    terms: terms.clone(),
                    last: 0,
                    urls: Vec::new(),
                    visits: Vec::new(),
                });
                if entry.last > group.last {
                    group.terms = terms;
                    group.last = entry.last;
                }
                group.urls.push(entry.url.clone());
                group.visits.push((entry.visits, entry.typed, entry.last, entry.recent.clone()));
            }
            None => pages.push(PreparedPage::new(entry)),
        }
    }
    Prepared {
        pages,
        searches: searches.into_values().collect(),
    }
}

/// The prepared history for `library` and `searcher`, built if either
/// changed: keystrokes reuse it, without walking history to look. The
/// caller holds the library lock, so a build reads a history that isn't
/// changing under it. The searcher is kept, not only its address: a new
/// one could otherwise come to the same address and match a stale entry.
static PREPARED: Mutex<Option<PreparedFor>> = Mutex::new(None);

/// A prepared history, with the history's generation and the searcher
/// it was prepared for.
type PreparedFor = (u64, Arc<Searcher>, Arc<Prepared>);

pub fn cached(library: &crate::library::Library, searcher: &Arc<Searcher>) -> Arc<Prepared> {
    let generation = library.generation();
    let Ok(mut slot) = PREPARED.lock() else {
        return Arc::new(prepare(&library.history(), searcher));
    };
    if let Some((seen_generation, seen_searcher, prepared)) = &*slot
        && *seen_generation == generation
        && Arc::ptr_eq(seen_searcher, searcher)
    {
        return prepared.clone();
    }
    let built = Arc::new(prepare(&library.history(), searcher));
    *slot = Some((generation, searcher.clone(), built.clone()));
    built
}

/// The suggestions for `text`, completed inline if `complete` (not right
/// after a deletion, nor with the cursor before the end).
/// The suggestions for `text` from prepared history, completed inline
/// if `complete` (not right after a deletion, nor with the cursor
/// before the end).
pub fn suggest_prepared(text: &str, complete: bool, prepared: &Prepared, now: u64, searcher: &Searcher) -> Suggestions {
    let typed = text.trim_start();
    if typed.trim().is_empty() {
        return Suggestions::default();
    }
    let query = typed.trim_end();
    let pages: Vec<Page> = prepared.pages.iter().map(|page| Page::from_prepared(page, now)).collect();

    // What Enter does without suggestions.
    let address = address(query);
    let search = Suggestion {
        kind: Kind::Search,
        url: searcher.search(query),
        fill: text.to_string(),
        text: query.to_string(),
        bold: Vec::new(),
        removes: Vec::new(),
        engine: None,
    };

    let mut completion = String::new();
    // A keyword's engine searches first.
    let mut first = searcher.keyword(query).map(|(engine, rest)| Suggestion {
        url: engine.search(rest),
        text: rest.to_string(),
        engine: Some(engine.name.clone()),
        ..search.clone()
    });
    if first.is_none()
        && complete
        && !typed.contains(char::is_whitespace)
        && let Some((rest, row)) = inline(typed, &pages, now)
    {
        completion = rest;
        first = Some(Suggestion {
            fill: format!("{text}{completion}"),
            ..row
        });
    }
    let first = first.unwrap_or_else(|| match &address {
        // An address in history shows as its page.
        Some(url) => match pages.iter().find(|page| same_page(page.url, url)) {
            Some(page) => Suggestion {
                fill: text.to_string(),
                ..page.row(&[], &[])
            },
            None => Suggestion {
                kind: Kind::Address,
                url: url.clone(),
                fill: text.to_string(),
                text: query.to_string(),
                bold: Vec::new(),
                removes: Vec::new(),
                engine: None,
            },
        },
        None => search.clone(),
    });

    let mut rows = vec![first];
    if rows[0].kind != Kind::Search || rows[0].engine.is_some() {
        rows.push(search);
    }
    rows.extend(past_searches_prepared(typed, prepared, now, searcher));
    let terms = terms(query);
    let mut matches: Vec<(f32, Suggestion)> = pages
        .iter()
        .filter(|page| !rows.iter().any(|row| same_page(&row.url, page.url)))
        .filter_map(|page| page.matching(&terms))
        .collect();
    matches.sort_by(|(a, a_row), (b, b_row)| {
        b.total_cmp(a).then(a_row.url.len().cmp(&b_row.url.len()))
    });
    rows.extend(matches.into_iter().map(|(_, row)| row));
    rows.truncate(MAX_ROWS);
    Suggestions { rows, completion }
}

/// The sites visited most, for the field before anything is typed in it:
/// each site once, as its root page if that was visited, else its page
/// visited most, ranked by all its pages' frecency together. Google's
/// result pages aren't sites, nor are brwsr's own pages. At most
/// [`MAX_ROWS`]; a row removes all its site's pages from history.
/// The sites visited most, from prepared history (see `Prepared`):
/// its pages already leave out the searches.
pub fn most_visited_prepared(prepared: &Prepared, now: u64) -> Vec<Suggestion> {
    let own = format!("{}:", pages::SCHEME);
    // By host: the pages' frecency together, the page to show, every page.
    let mut sites: HashMap<String, (f32, Page, Vec<String>)> = HashMap::new();
    for page in prepared.pages.iter().map(|page| Page::from_prepared(page, now)) {
        if page.url.starts_with(&own) {
            continue;
        }
        // Pages without a host (files) are each their own.
        let site = match page.host() {
            "" => page.url.to_string(),
            host => host.to_string(),
        };
        match sites.entry(site) {
            Entry::Vacant(vacant) => {
                let url = page.url.to_string();
                vacant.insert((page.frecency, page, vec![url]));
            }
            Entry::Occupied(mut occupied) => {
                let (frecency, shown, urls) = occupied.get_mut();
                *frecency += page.frecency;
                urls.push(page.url.to_string());
                if (page.is_root(), page.frecency) > (shown.is_root(), shown.frecency) {
                    *shown = page;
                }
            }
        }
    }
    let mut sites: Vec<_> = sites.into_values().collect();
    sites.sort_by(|(a, a_page, _), (b, b_page, _)| {
        b.total_cmp(a).then(a_page.url.cmp(b_page.url))
    });
    sites
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, page, urls)| Suggestion {
            removes: urls,
            ..page.row(&[], &[])
        })
        .collect()
}

/// A page in history, ready to match: a borrowed view of a PreparedPage.
struct Page<'a> {
    url: &'a str,
    /// The address as shown: no scheme, "www." or trailing slash on a site's
    /// root, and its lowercase, and where its host ends.
    shown: &'a Folded,
    host_end: usize,
    title: &'a Folded,
    typed: u32,
    visits: u32,
    last: u64,
    frecency: f32,
}

impl<'a> Page<'a> {
    fn from_prepared(page: &'a PreparedPage, now: u64) -> Self {
        Self {
            url: &page.url,
            shown: &page.shown,
            host_end: page.host_end,
            title: &page.title,
            typed: page.typed,
            visits: page.visits,
            last: page.last,
            frecency: frecency_of(page.visits, page.typed, &page.recent, page.last, now),
        }
    }

    fn host(&self) -> &str {
        &self.shown.lower[..self.host_end]
    }

    /// Whether it's a site's root page.
    fn is_root(&self) -> bool {
        self.host_end == self.shown.text.len()
    }

    /// The score and the row when every term matches.
    fn matching(&self, terms: &[String]) -> Option<(f32, Suggestion)> {
        if terms.is_empty() {
            return None;
        }
        let (mut url_bold, mut title_bold) = (Vec::new(), Vec::new());
        let mut topicality = 0.;
        for term in terms {
            let mut best: f32 = 0.;
            for (at, _) in self.shown.lower.match_indices(term.as_str()) {
                let word = word_start(&self.shown.lower, at);
                let score = if at == 0 {
                    1.
                } else if at < self.host_end && word {
                    0.7
                } else if at < self.host_end && term.chars().count() >= 3 {
                    0.3
                } else if word {
                    0.4
                } else {
                    continue;
                };
                best = best.max(score);
                url_bold.push(self.shown.original(at..at + term.len()));
            }
            for (at, _) in self.title.lower.match_indices(term.as_str()) {
                if word_start(&self.title.lower, at) {
                    best = best.max(0.6);
                    title_bold.push(self.title.original(at..at + term.len()));
                }
            }
            if best == 0. {
                return None;
            }
            topicality += best;
        }
        topicality /= terms.len() as f32;
        // A site's root page before its deeper ones.
        let root = if self.is_root() { 1.1 } else { 1. };
        Some((topicality * self.frecency * root, self.row(&url_bold, &title_bold)))
    }

    /// The page's row, with `url_bold` and `title_bold` in bold.
    fn row(&self, url_bold: &[Range<usize>], title_bold: &[Range<usize>]) -> Suggestion {
        let shown = &self.shown.text;
        let title = &self.title.text;
        let (text, bold) = if title.is_empty() || title == shown {
            (shown.clone(), merge(url_bold.to_vec()))
        } else {
            (title.clone(), merge(title_bold.to_vec()))
        };
        Suggestion {
            kind: Kind::Page,
            url: self.url.to_string(),
            fill: shown.clone(),
            text,
            bold,
            removes: vec![self.url.to_string()],
            engine: None,
        }
    }
}

/// The inline completion for `typed` (no whitespace), and its row: a site
/// whose host `typed` starts, or, once a path is typed, a page.
fn inline(typed: &str, pages: &[Page], now: u64) -> Option<(String, Suggestion)> {
    let lower = strip_prefixes(&typed.to_lowercase()).to_string();
    if lower.is_empty() {
        return None;
    }
    if !lower.contains('/') {
        // Sites, with their visits taken together.
        let mut sites: HashMap<&str, Site> = HashMap::new();
        for page in pages {
            let site = sites.entry(page.host()).or_default();
            site.typed += page.typed;
            site.visits += page.visits;
            site.last = site.last.max(page.last);
            site.frecency += page.frecency;
            if page.host_end == page.shown.text.len() {
                site.root = Some(page);
            }
            if site.any.is_none_or(|any: &Page| any.frecency < page.frecency) {
                site.any = Some(page);
            }
        }
        let (host, site) = sites
            .into_iter()
            .filter(|(host, site)| host.starts_with(&lower) && site.promotable(now))
            .max_by(|(a_host, a), (b_host, b)| {
                a.frecency.total_cmp(&b.frecency).then(b_host.len().cmp(&a_host.len()))
            })?;
        let rest = host[lower.len()..].to_string();
        let row = match site.root {
            Some(root) => root.row(&[], &[]),
            // A site whose root wasn't visited: the root, as its pages' are.
            None => {
                let any = site.any?;
                let url = Url::parse(any.url).ok()?;
                let root = format!("{}://{}/", url.scheme(), url.host_str()?);
                Suggestion {
                    kind: Kind::Address,
                    url: root,
                    fill: String::new(),
                    text: host.to_string(),
                    bold: Vec::new(),
                    removes: Vec::new(),
                    engine: None,
                }
            }
        };
        return Some((rest, row));
    }
    // A page whose address (with its trailing slash) starts with `typed`.
    let page = pages
        .iter()
        .filter(|page| {
            promotable(page.typed, page.visits, page.last, now)
                && full_url(page.url).to_lowercase().starts_with(&lower)
        })
        .max_by(|a, b| a.frecency.total_cmp(&b.frecency).then(b.url.len().cmp(&a.url.len())))?;
    let full = full_url(page.url);
    Some((full.get(lower.len()..)?.to_string(), page.row(&[], &[])))
}

#[derive(Default)]
struct Site<'a> {
    typed: u32,
    visits: u32,
    last: u64,
    frecency: f32,
    root: Option<&'a Page<'a>>,
    any: Option<&'a Page<'a>>,
}

impl Site<'_> {
    fn promotable(&self, now: u64) -> bool {
        promotable(self.typed, self.visits, self.last, now)
    }
}

/// Whether a site or page may complete inline: typed before, or visited 4
/// times and in the last 3 days (Chromium's rule).
fn promotable(typed: u32, visits: u32, last: u64, now: u64) -> bool {
    typed > 0 || (visits >= 4 && now.saturating_sub(last) < 3 * DAY)
}

/// Past searches starting with `typed`, most frecent first, from the
/// prepared groups (see `Prepared`).
fn past_searches_prepared(typed: &str, prepared: &Prepared, now: u64, searcher: &Searcher) -> Vec<Suggestion> {
    let lower = typed.to_lowercase();
    let mut searches: Vec<(&PastGroup, f32)> = prepared
        .searches
        .iter()
        .filter(|group| group.lower.starts_with(&lower) && group.lower != lower.trim_end())
        .map(|group| {
            let score = group
                .visits
                .iter()
                .map(|(visits, typed, last, recent)| frecency_of(*visits, *typed, recent, *last, now))
                .sum();
            (group, score)
        })
        .collect();
    searches.sort_by(|a, b| b.1.total_cmp(&a.1));
    searches
        .into_iter()
        .take(MAX_SEARCHES)
        .map(|(group, _)| {
            let terms = &group.terms;
            let folded = Folded::new(terms);
            let typed_end = folded.original(0..lower.len().min(folded.lower.len())).end;
            Suggestion {
                kind: Kind::PastSearch,
                url: searcher.search(terms),
                fill: terms.clone(),
                bold: (typed_end < terms.len())
                    .then_some(typed_end..terms.len())
                    .into_iter()
                    .collect(),
                text: terms.clone(),
                removes: group.urls.clone(),
                engine: None,
            }
        })
        .collect()
}

/// How often and how lately a page was visited, from stored visit times.
fn frecency_of(visits: u32, typed: u32, recent: &[u64], last: u64, now: u64) -> f32 {
    let visits = visits.max(1) as f32;
    let typed = (typed as f32).min(visits);
    let weight = (visits - typed + TYPED_WEIGHT * typed) / visits;
    let times = if recent.is_empty() { std::slice::from_ref(&last) } else { recent };
    let recency =
        times.iter().map(|&time| recency(now.saturating_sub(time))).sum::<f32>() / times.len() as f32;
    // Visits beyond the latest ones count too, less and less.
    recency * weight * (1. + visits).ln()
}

/// How much a visit `age` ago counts (in buckets, as Chromium's).
fn recency(age: u64) -> f32 {
    match age / DAY {
        0..4 => 100.,
        4..8 => 70.,
        8..16 => 50.,
        16..32 => 30.,
        32..90 => 15.,
        _ => 5.,
    }
}

/// The words typed, lowercase, without a scheme or "www.".
fn terms(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(|term| strip_prefixes(term).to_string())
        .filter(|term| !term.is_empty())
        .collect()
}

fn strip_prefixes(text: &str) -> &str {
    let text = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .unwrap_or(text);
    text.strip_prefix("www.").unwrap_or(text)
}

/// `url` without its scheme or "www.".
fn full_url(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

/// `url` as shown: also without the slash of a site's root.
fn shown_url(url: &str) -> String {
    let full = full_url(url);
    match full.strip_suffix('/') {
        Some(host) if !host.contains('/') => host.to_string(),
        _ => full.to_string(),
    }
}

fn same_page(a: &str, b: &str) -> bool {
    shown_url(a) == shown_url(b)
}

fn word_start(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|before| !before.is_alphanumeric())
}

/// Sorts `ranges` and joins those that touch.
fn merge(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Text and its lowercase, mapping offsets in one to the other.
struct Folded {
    text: String,
    lower: String,
    /// For each byte of `lower`, the offset of its character in `text`.
    offsets: Vec<usize>,
}

impl Folded {
    fn new(text: &str) -> Self {
        let mut lower = String::with_capacity(text.len());
        let mut offsets = Vec::with_capacity(text.len() + 1);
        for (at, ch) in text.char_indices() {
            for ch in ch.to_lowercase() {
                let before = lower.len();
                lower.push(ch);
                offsets.resize(offsets.len() + lower.len() - before, at);
            }
        }
        offsets.push(text.len());
        Self {
            text: text.to_string(),
            lower,
            offsets,
        }
    }

    /// The range of `text` that `range` of `lower` came from.
    fn original(&self, range: Range<usize>) -> Range<usize> {
        self.offsets[range.start]..self.offsets[range.end]
    }
}

/// The address `text` stands for, if it looks like one.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if let Ok(url) = Url::parse(text)
        && matches!(
            url.scheme(),
            "http" | "https" | "file" | "about" | "chrome" | "data" | pages::SCHEME
        )
    {
        return Some(url.into());
    }
    if text.contains(char::is_whitespace) {
        return None;
    }
    let localhost = text.starts_with("localhost");
    let scheme = if localhost { "http" } else { "https" };
    if !(text.contains('.') || localhost) {
        return None;
    }
    Url::parse(&format!("{scheme}://{text}")).ok().map(Into::into)
}

/// Where Enter takes `text`: its address, or a search for it.
pub fn to_url(text: &str) -> String {
    to_url_with(&Searcher::current(), text)
}

/// Where `text` goes: an address, or a search, with the engine a keyword
/// names or else the field's own.
fn to_url_with(searcher: &Searcher, text: &str) -> String {
    address(text).unwrap_or_else(|| match searcher.keyword(text) {
        Some((engine, rest)) => engine.search(rest),
        None => searcher.search(text.trim()),
    })
}

/// Ctrl+Enter's: a single word as a .com site, as in Chromium.
pub fn to_com_url(text: &str) -> String {
    let word = text.trim();
    if !word.is_empty() && !word.contains(|ch: char| ch.is_whitespace() || ".:/".contains(ch)) {
        return format!("https://www.{word}.com/");
    }
    to_url(text)
}

/// A search for `text` with the field's engine (see `engines.rs`).
pub fn search_url(text: &str) -> String {
    Searcher::current().search(text)
}

/// The language Chromium tells pages (`navigator.language`, `Accept-Language`),
/// as a BCP 47 tag such as `en-US`: on Linux it reads it from the environment
/// as GLib does, the first set of `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and
/// `LANG`, and falls back to en-US, for C too. Chromium may narrow the region
/// to a locale it has (en_DK is en-US to it); Google takes either.
pub fn language() -> &'static str {
    static LANGUAGE: OnceLock<String> = OnceLock::new();
    LANGUAGE.get_or_init(|| language_in(|name| std::env::var(name).ok()))
}

fn language_in(var: impl Fn(&str) -> Option<String>) -> String {
    let value = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&var)
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    // LANGUAGE is a list (`da:en`), the others one locale (`en_US.UTF-8`,
    // `ca_ES@valencia`).
    let locale = value.split(':').find(|locale| !locale.is_empty()).unwrap_or_default();
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    match locale {
        "" | "C" | "POSIX" => "en-US".into(),
        locale => locale.replace('_', "-"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searcher() -> Searcher {
        Searcher::with(&[])
    }

    #[test]
    fn caches_prepared_history_per_change_and_searcher() {
        let mut library = crate::library::Library::in_memory();
        library.visit("https://a.example/", "A", false);
        let engines = Arc::new(searcher());
        let first = super::cached(&library, &engines);
        assert!(Arc::ptr_eq(&first, &super::cached(&library, &engines)));
        // Another searcher, though alike: the engines may have changed.
        let other = Arc::new(searcher());
        assert!(!Arc::ptr_eq(&first, &super::cached(&library, &other)));
        // History changed.
        let before = super::cached(&library, &other);
        library.visit("https://b.example/", "B", false);
        let after = super::cached(&library, &other);
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(after.pages.len(), 2);
    }

    fn suggest(text: &str, complete: bool, history: &[Visited], now: u64) -> Suggestions {
        let searcher = searcher();
        let refs: Vec<_> = history.iter().collect();
        let prepared = super::prepare(&refs, &searcher);
        super::suggest_prepared(text, complete, &prepared, now, &searcher)
    }

    fn most_visited(history: &[Visited], now: u64) -> Vec<Suggestion> {
        let refs: Vec<_> = history.iter().collect();
        let prepared = super::prepare(&refs, &searcher());
        super::most_visited_prepared(&prepared, now)
    }

    fn to_url(text: &str) -> String {
        to_url_with(&searcher(), text)
    }

    const NOW: u64 = 1_800_000_000_000;

    fn visited(url: &str, title: &str, visits: u32, typed: u32, days_ago: u64) -> Visited {
        let last = NOW - days_ago * DAY;
        Visited {
            url: url.into(),
            title: title.into(),
            first: last,
            last,
            visits,
            typed,
            recent: vec![last; visits.min(10) as usize],
        }
    }

    fn urls(suggestions: &Suggestions) -> Vec<&str> {
        suggestions.rows.iter().map(|row| row.url.as_str()).collect()
    }

    #[test]
    fn lists_the_sites_visited_most_once_each() {
        let history = [
            visited("https://docs.rs/gpui", "gpui - Rust", 3, 0, 1),
            visited("https://docs.rs/", "Docs.rs", 1, 0, 1),
            visited("https://zed.dev/blog/gpui", "Zed's GPUI framework", 30, 0, 1),
            visited("https://zed.dev/blog", "Blog", 2, 0, 1),
            visited("https://example.com/", "Example", 1, 0, 100),
            visited("https://www.google.com/search?q=gpui", "gpui - Google Search", 50, 0, 1),
            visited("brwsr://history/", "History", 50, 0, 1),
        ];
        let rows = most_visited(&history, NOW);
        let shown: Vec<&str> = rows.iter().map(|row| row.url.as_str()).collect();
        // A site's root where it was visited, else its page visited most.
        assert_eq!(
            shown,
            ["https://zed.dev/blog/gpui", "https://docs.rs/", "https://example.com/"]
        );
        assert_eq!(rows[1].text, "Docs.rs");
        assert_eq!(rows[1].removes, ["https://docs.rs/gpui", "https://docs.rs/"]);
    }

    #[test]
    fn interprets_what_is_typed() {
        assert_eq!(to_url("example.com"), "https://example.com/");
        assert_eq!(to_url("localhost:3000"), "http://localhost:3000/");
        assert_eq!(to_url("rust & gpui"), "https://duckduckgo.com/?q=rust+%26+gpui");
        assert_eq!(to_url("gh gpui"), "https://github.com/search?q=gpui");
        assert_eq!(to_com_url("github"), "https://www.github.com/");
        assert_eq!(to_com_url("example.org"), "https://example.org/");
    }

    #[test]
    fn reads_the_language_as_chromium_does() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            language_in(|name| vars.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string()))
        };
        assert_eq!(env(&[("LANG", "en_US.UTF-8")]), "en-US");
        assert_eq!(env(&[("LANG", "en_US.UTF-8"), ("LC_MESSAGES", "da_DK.UTF-8")]), "da-DK");
        assert_eq!(env(&[("LANG", "da_DK.UTF-8"), ("LANGUAGE", ":pt_BR:en")]), "pt-BR");
        assert_eq!(env(&[("LANG", "ca_ES@valencia")]), "ca-ES");
        assert_eq!(env(&[("LC_ALL", "C"), ("LANG", "de_DE.UTF-8")]), "en-US");
        assert_eq!(env(&[("LANGUAGE", ""), ("LANG", "de_DE.UTF-8")]), "de-DE");
        assert_eq!(env(&[("LANG", "C.UTF-8")]), "en-US");
        assert_eq!(env(&[]), "en-US");
    }

    #[test]
    fn completes_typed_sites_to_their_root() {
        let history = [
            visited("https://github.com/rust-lang/rust", "rust-lang/rust", 3, 0, 1),
            visited("https://github.com/", "GitHub", 2, 1, 1),
            visited("https://www.gitlab.com/", "GitLab", 1, 0, 1),
        ];
        let suggestions = suggest("Git", true, &history, NOW);
        assert_eq!(suggestions.completion, "hub.com");
        assert_eq!(suggestions.rows[0].url, "https://github.com/");
        assert_eq!(suggestions.rows[0].fill, "Github.com");
        // Then the search, then the other pages.
        assert_eq!(suggestions.rows[1].kind, Kind::Search);
        assert_eq!(
            urls(&suggestions)[2..],
            ["https://github.com/rust-lang/rust", "https://www.gitlab.com/"]
        );
        // Not right after a deletion.
        let deleted = suggest("git", false, &history, NOW);
        assert_eq!(deleted.completion, "");
        assert_eq!(deleted.rows[0].kind, Kind::Search);
    }

    #[test]
    fn completes_only_sites_typed_or_visited_often_lately() {
        let seldom = [visited("https://example.com/", "Example", 3, 0, 0)];
        assert_eq!(suggest("exa", true, &seldom, NOW).completion, "");
        let often = [visited("https://example.com/a", "Example", 4, 0, 1)];
        let suggestions = suggest("exa", true, &often, NOW);
        assert_eq!(suggestions.completion, "mple.com");
        // The site's root, though only a page on it was visited.
        assert_eq!(suggestions.rows[0].url, "https://example.com/");
        let long_ago = [visited("https://example.com/", "Example", 9, 0, 5)];
        assert_eq!(suggest("exa", true, &long_ago, NOW).completion, "");
    }

    #[test]
    fn completes_paths() {
        let history = [visited("https://github.com/rust-lang/rust", "Rust", 2, 1, 0)];
        let suggestions = suggest("github.com/rust-lang/r", true, &history, NOW);
        assert_eq!(suggestions.completion, "ust");
        assert_eq!(suggestions.rows[0].url, "https://github.com/rust-lang/rust");
    }

    #[test]
    fn matches_words_and_ranks_by_frecency() {
        let history = [
            visited("https://docs.rs/gpui", "gpui - Rust", 1, 0, 100),
            visited("https://zed.dev/blog/gpui", "Zed's GPUI framework", 30, 0, 1),
            // Inside a word of a title doesn't count.
            visited("https://example.com/", "Mygpui", 50, 5, 0),
        ];
        let suggestions = suggest("gpui", true, &history, NOW);
        assert_eq!(
            urls(&suggestions)[1..],
            ["https://zed.dev/blog/gpui", "https://docs.rs/gpui"]
        );
        let zed = &suggestions.rows[1];
        assert_eq!(zed.text, "Zed's GPUI framework");
        let bold: Vec<&str> = zed.bold.iter().map(|range| &zed.text[range.clone()]).collect();
        assert_eq!(bold, ["GPUI"]);
        // Every word must match.
        assert_eq!(suggest("gpui blog", true, &history, NOW).rows.len(), 2);
    }

    #[test]
    fn shows_past_searches_not_their_pages() {
        let history = [
            visited("https://www.google.com/search?q=rust+gpui", "rust gpui - Google Search", 2, 2, 0),
            visited("https://www.google.com/search?q=Rust+Borrow&ei=1", "", 1, 1, 0),
            visited("https://www.rust-lang.org/", "Rust", 1, 0, 0),
        ];
        let suggestions = suggest("rust", true, &history, NOW);
        let kinds: Vec<Kind> = suggestions.rows.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, [Kind::Search, Kind::PastSearch, Kind::PastSearch, Kind::Page]);
        let past = &suggestions.rows[1];
        assert_eq!((past.text.as_str(), &past.text[past.bold[0].clone()]), ("rust gpui", " gpui"));
        assert_eq!(past.url, searcher().search("rust gpui"));
    }

    #[test]
    fn searches_a_keywords_engine_first() {
        let history = [visited("https://github.com/zed-industries/zed", "gh pages", 1, 0, 0)];
        let suggestions = suggest("gh zed", true, &history, NOW);
        let first = &suggestions.rows[0];
        assert_eq!((first.kind, first.engine.as_deref()), (Kind::Search, Some("GitHub")));
        assert_eq!((first.url.as_str(), first.text.as_str()), ("https://github.com/search?q=zed", "zed"));
        // Then the field's own search, for all that was typed.
        assert_eq!(suggestions.rows[1].url, "https://duckduckgo.com/?q=gh+zed");
        assert_eq!(suggestions.rows[1].engine, None);
    }

    #[test]
    fn shows_a_typed_address_in_history_as_its_page() {
        let history = [visited("https://example.com/", "Example Domain", 1, 0, 0)];
        let suggestions = suggest("example.com", false, &history, NOW);
        assert_eq!(suggestions.rows[0].kind, Kind::Page);
        assert_eq!(suggestions.rows[0].text, "Example Domain");
        assert_eq!(suggestions.rows.len(), 2);
    }
}
