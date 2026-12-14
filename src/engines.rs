//! Search engines: the one the smart search field searches (DuckDuckGo,
//! Google, or one added in Settings), and the others a keyword before a search
//! reaches once: "w Copenhagen" or "!w Copenhagen" searches Wikipedia, as
//! DuckDuckGo's bangs do, and "Copenhagen !w" too.
//!
//! An engine is an address with `%s` where the search goes. The general
//! web engines' result pages count as searches in history (see
//! `Searcher::terms`), so the field suggests them as past searches.

use crate::settings::{self, CustomEngine, Settings, Toggle};
use std::sync::{Arc, Mutex};
use url::Url;

/// An engine: its name, its keyword, the address of its searches with `%s`
/// for the search, and, if it searches the web, what its result pages look
/// like (they are searches in history).
#[derive(Clone, Debug, PartialEq)]
pub struct Engine {
    pub name: String,
    pub keyword: String,
    pub url: String,
    results: Option<Results>,
}

/// A web engine's result pages: their host (without `www.`), path, and the
/// parameter the search is in. Read from the address once, as history is
/// matched against them twice a keystroke: parsing the templates for each
/// page took 11 to 42 ms a keystroke over 10,000 pages (a quarter to all
/// with a query, Ryzen 7 8745HS); read once, and with only pages on an
/// engine's host parsed (see `Searcher::terms`), 0.8 to 1.7 ms.
#[derive(Clone, Debug, PartialEq)]
struct Results {
    host: String,
    path: String,
    parameter: String,
}

impl Results {
    fn of(template: &str) -> Option<Self> {
        let template = Url::parse(&template.replace("%l", "en")).ok()?;
        let parameter = template.query_pairs().find(|(_, value)| value == "%s")?.0.into_owned();
        Some(Self {
            host: bare(&template)?,
            path: template.path().to_string(),
            parameter,
        })
    }
}

/// `url`'s host, without `www.`.
fn bare(url: &Url) -> Option<String> {
    url.host_str().map(|host| host.strip_prefix("www.").unwrap_or(host).to_string())
}

/// The engines brwsr knows: (name, keyword, address, searches the web).
/// The first is `settings::DEFAULT_ENGINE`.
const BUILT_IN: &[(&str, &str, &str, bool)] = &[
    ("DuckDuckGo", "ddg", "https://duckduckgo.com/?q=%s", true),
    ("Google", "g", "https://www.google.com/search?q=%s", true),
    ("DuckDuckGo Lite", "ddgl", "https://lite.duckduckgo.com/lite/?q=%s", true),
    ("Brave Search", "brave", "https://search.brave.com/search?q=%s", true),
    ("Startpage", "sp", "https://www.startpage.com/sp/search?query=%s", true),
    ("Kagi", "k", "https://kagi.com/search?q=%s", true),
    ("Ecosia", "eco", "https://www.ecosia.org/search?q=%s", true),
    ("Qwant", "qw", "https://www.qwant.com/?q=%s", true),
    ("Mojeek", "mj", "https://www.mojeek.com/search?q=%s", true),
    ("Bing", "bing", "https://www.bing.com/search?q=%s", true),
    ("Perplexity", "pp", "https://www.perplexity.ai/search?q=%s", false),
    ("ChatGPT", "gpt", "https://chatgpt.com/?q=%s", false),
    ("Claude", "claude", "https://claude.ai/new?q=%s", false),
    ("Google AI Mode", "ai", "https://www.google.com/search?udm=50&q=%s", false),
    // In the language pages are told (see `suggest::language`).
    ("Wikipedia", "w", "https://%l.wikipedia.org/w/index.php?search=%s", false),
    ("YouTube", "yt", "https://www.youtube.com/results?search_query=%s", false),
    ("GitHub", "gh", "https://github.com/search?q=%s", false),
    ("Arch Wiki", "aw", "https://wiki.archlinux.org/index.php?search=%s", false),
    ("Arch packages", "pac", "https://archlinux.org/packages/?q=%s", false),
    ("AUR", "aur", "https://aur.archlinux.org/packages?K=%s", false),
    ("MDN Web Docs", "mdn", "https://developer.mozilla.org/search?q=%s", false),
    ("docs.rs", "rs", "https://docs.rs/releases/search?query=%s", false),
    ("crates.io", "crates", "https://crates.io/search?q=%s", false),
    ("Hacker News", "hn", "https://hn.algolia.com/?q=%s", false),
    ("Reddit", "r", "https://www.reddit.com/search/?q=%s", false),
    ("OpenStreetMap", "osm", "https://www.openstreetmap.org/search?query=%s", false),
    ("Google Maps", "m", "https://www.google.com/maps/search/%s", false),
    ("Wolfram Alpha", "wa", "https://www.wolframalpha.com/input?i=%s", false),
    ("Internet Archive", "wb", "https://web.archive.org/web/*/%s", false),
];

/// Whether `keyword` is a built-in engine's, which an added one can't take.
pub fn taken(keyword: &str) -> bool {
    BUILT_IN.iter().any(|&(_, own, _, _)| own == keyword)
}

/// The built-in engines, as the settings page lists their keywords.
pub fn built_in() -> impl Iterator<Item = Engine> {
    BUILT_IN.iter().map(|&(name, keyword, url, web)| Engine {
        name: name.into(),
        keyword: keyword.into(),
        url: url.into(),
        results: if web { Results::of(url) } else { None },
    })
}

impl Engine {
    fn custom(engine: &CustomEngine) -> Self {
        Self {
            name: engine.name.clone(),
            keyword: engine.keyword.clone(),
            url: engine.url.clone(),
            results: Results::of(&engine.url),
        }
    }

    /// The address of a search for `text`. Google's is in the language pages
    /// are told: it answers in the language of the country it places the
    /// address in, whatever the browser says, and translates results into
    /// it: Danish to a browser that says en-US, from Denmark, signed out
    /// (tested 2026-12-10). `hl` overrides that.
    pub fn search(&self, text: &str) -> String {
        let language = crate::suggest::language();
        let template = self.url.replace("%l", language.split('-').next().unwrap_or("en"));
        let query = template.find('?');
        let at = template.find("%s").unwrap_or(template.len());
        let encoded: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
        // In the path, a space is %20; `+` is one only in the query.
        let encoded = match query {
            Some(query) if query < at => encoded,
            _ => encoded.replace('+', "%20"),
        };
        let mut url = template.replacen("%s", &encoded, 1);
        if url.starts_with("https://www.google.com/search?") {
            url.push_str("&hl=");
            url.push_str(language);
        }
        url
    }

    /// Its front page: the root of its searches' site.
    pub fn home(&self) -> String {
        Url::parse(&self.search(""))
            .ok()
            .map(|url| format!("{}/", url.origin().ascii_serialization()))
            .unwrap_or_else(|| "about:blank".into())
    }

    /// The search `url` is a result page of, if it's one of this engine's:
    /// the same host (`host`, `url`'s without `www.`) and path, with the
    /// search in the parameter `%s` is in. Google's sites in other countries
    /// count too.
    fn terms(&self, url: &Url, host: &str) -> Option<String> {
        let results = self.results.as_ref()?;
        let own = &results.host;
        let same_host = host == own || own == "google.com" && host.starts_with("google.");
        if !same_host || url.path() != results.path {
            return None;
        }
        let (_, terms) = url.query_pairs().find(|(key, _)| *key == results.parameter)?;
        let terms = terms.trim();
        (!terms.is_empty()).then(|| terms.to_string())
    }
}

/// The engines as the settings have them: the field's own, and those
/// keywords reach.
#[derive(Clone, Debug)]
pub struct Searcher {
    default: Engine,
    engines: Vec<Engine>,
    keywords: bool,
}

impl Searcher {
    /// As the settings are now.
    pub fn current() -> Self {
        Self::from_settings(&settings::lock())
    }

    /// As the settings are now, cached until they change: building one
    /// parses every engine's address, and suggesting asks per keystroke.
    pub fn current_arc() -> Arc<Self> {
        static CACHE: Mutex<Option<(u64, Arc<Searcher>)>> = Mutex::new(None);
        let generation = settings::generation();
        if let Ok(slot) = CACHE.lock()
            && let Some((seen, searcher)) = &*slot
            && *seen == generation
        {
            return searcher.clone();
        }
        let built = Arc::new(Self::current());
        if let Ok(mut slot) = CACHE.lock() {
            *slot = Some((generation, built.clone()));
        }
        built
    }

    pub fn from_settings(settings: &Settings) -> Self {
        let engines: Vec<Engine> = built_in()
            .chain(settings.custom_engines().iter().map(Engine::custom))
            .collect();
        let chosen = settings.search_engine();
        let keyword = match chosen {
            settings::GOOGLE_ENGINE => Some("g"),
            _ => chosen.strip_prefix("custom:"),
        };
        let default = keyword
            .and_then(|keyword| engines.iter().find(|engine| engine.keyword == keyword))
            .unwrap_or(&engines[0])
            .clone();
        Self {
            default,
            engines,
            keywords: settings.is_on(Toggle::Keywords),
        }
    }

    /// The field's own engine.
    pub fn engine(&self) -> &Engine {
        &self.default
    }

    /// A search for `text` with the field's own engine.
    pub fn search(&self, text: &str) -> String {
        self.default.search(text)
    }

    /// The engine a keyword in `text` names, and the search without it: a
    /// keyword (or `!` and it) first, or `!` and it last. `None` unless
    /// keywords are on and there's a search besides.
    pub fn keyword<'a>(&self, text: &'a str) -> Option<(&Engine, &'a str)> {
        if !self.keywords {
            return None;
        }
        let text = text.trim();
        let find = |word: &str| {
            let word = word.to_lowercase();
            self.engines.iter().find(|engine| engine.keyword == word)
        };
        if let Some((first, rest)) = text.split_once(char::is_whitespace)
            && let Some(engine) = find(first.strip_prefix('!').unwrap_or(first))
            && !rest.trim().is_empty()
        {
            return Some((engine, rest.trim()));
        }
        let (rest, last) = text.rsplit_once(char::is_whitespace)?;
        let engine = find(last.strip_prefix('!')?)?;
        (!rest.trim().is_empty()).then(|| (engine, rest.trim()))
    }

    /// The search of a web engine's result page at `url`, which history
    /// shows as a search rather than a page.
    pub fn terms(&self, url: &str) -> Option<String> {
        // Cheap first: most pages in history aren't searches, so none
        // without a query or on another host is parsed.
        let host = url.split_once("://")?.1.split(['/', '?', '#', ':']).next()?;
        let host = host.strip_prefix("www.").unwrap_or(host);
        let engine_host = |engine: &Engine| {
            engine.results.as_ref().is_some_and(|results| {
                results.host.eq_ignore_ascii_case(host) || results.host == "google.com" && host.starts_with("google.")
            })
        };
        if !url.contains('?') || !self.engines.iter().chain([&self.default]).any(engine_host) {
            return None;
        }
        let url = Url::parse(url).ok()?;
        let host = bare(&url)?;
        self.engines
            .iter()
            .chain([&self.default])
            .find_map(|engine| engine.terms(&url, &host))
    }

}

#[cfg(test)]
impl Searcher {
    /// DuckDuckGo's, with keywords on, and `custom` added.
    pub fn with(custom: &[CustomEngine]) -> Self {
        Self {
            default: built_in().next().unwrap(),
            engines: built_in().chain(custom.iter().map(Engine::custom)).collect(),
            keywords: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_duckduckgo() {
        let searcher = Searcher::with(&[]);
        assert_eq!(searcher.search("rust & gpui"), "https://duckduckgo.com/?q=rust+%26+gpui");
        assert_eq!(searcher.engine().home(), "https://duckduckgo.com/");
    }

    #[test]
    fn fills_in_the_search() {
        let engine = |keyword: &str| built_in().find(|engine| engine.keyword == keyword).unwrap();
        let google = engine("g").search("a b");
        assert!(google.starts_with("https://www.google.com/search?q=a+b&hl="), "{google}");
        assert_eq!(engine("m").search("a b"), "https://www.google.com/maps/search/a%20b");
        let wikipedia = engine("w").search("Tom");
        assert!(wikipedia.ends_with(".wikipedia.org/w/index.php?search=Tom"), "{wikipedia}");
        assert_eq!(engine("ai").home(), "https://www.google.com/");
    }

    #[test]
    fn reads_keywords() {
        let custom = CustomEngine { name: "Searx".into(), keyword: "sx".into(), url: "https://searx.example/search?q=%s".into() };
        let searcher = Searcher::with(&[custom]);
        let keyword = |text| searcher.keyword(text).map(|(engine, rest)| (engine.name.as_str(), rest));
        assert_eq!(keyword("w Copenhagen"), Some(("Wikipedia", "Copenhagen")));
        assert_eq!(keyword("!W Copenhagen  "), Some(("Wikipedia", "Copenhagen")));
        assert_eq!(keyword("rust borrow !gh"), Some(("GitHub", "rust borrow")));
        assert_eq!(keyword("sx linux"), Some(("Searx", "linux")));
        // Not without a search, nor a word that isn't one, nor a keyword
        // last without its `!`.
        assert_eq!(keyword("w"), None);
        assert_eq!(keyword("w "), None);
        assert_eq!(keyword("what is"), None);
        assert_eq!(keyword("rust gh"), None);
        assert!(Searcher { keywords: false, ..searcher.clone() }.keyword("w x").is_none());
        assert!(taken("w") && !taken("sx"));
    }

    #[test]
    fn knows_result_pages() {
        let searcher = Searcher::with(&[]);
        assert_eq!(searcher.terms("https://duckduckgo.com/?q=rust+gpui&ia=web").as_deref(), Some("rust gpui"));
        assert_eq!(searcher.terms("https://www.google.dk/search?q=rust&sca_esv=1").as_deref(), Some("rust"));
        assert_eq!(searcher.terms("https://search.brave.com/search?q=x").as_deref(), Some("x"));
        assert_eq!(searcher.terms("https://www.google.com/maps/search/x"), None);
        assert_eq!(searcher.terms("https://example.com/search?q=x"), None);
        assert_eq!(searcher.terms("https://duckduckgo.com/about"), None);
        assert_eq!(searcher.terms("https://DuckDuckGo.com:443/?q=x").as_deref(), Some("x"));
        // Not every site's search counts: Wikipedia's is a page.
        assert_eq!(searcher.terms("https://en.wikipedia.org/w/index.php?search=x"), None);
    }
}
