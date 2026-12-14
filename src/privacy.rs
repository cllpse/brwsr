//! What brwsr holds back from Google and other trackers, beyond blocking
//! ads (`adblock.rs`). Measured with this build's CEF on 28 sites (2026-12-12),
//! nothing here takes anything away from a site; each can be turned off in
//! the settings.
//!
//! - Chromium's own calls to Google, which CEF keeps from Chrome: it asks
//!   whether Google's AI Mode is available (`www.google.com/async/folae`,
//!   once a start), sends a fingerprint of each form it sees to Google's
//!   autofill server (84 requests over the 28 sites; brwsr has no autofill),
//!   asks Google the time, reports failed connections to Google's sites,
//!   sends `<a ping>`s, and offers pages the Privacy Sandbox's ad APIs
//!   (Topics, Protected Audience, Attribution Reporting).
//!   Switches turn these off as brwsr starts ([`switches`]). The component
//!   updater, Safe Browsing's lists and the spell-check dictionary stay:
//!   they carry no cookies, and the updater brings Widevine.
//! - Cookies on third-party ad and analytics requests: an ad or analytics
//!   request from inside another site goes without cookies and can't set any
//!   ([`strips_cookies`]). One doubleclick ID went out from 14 of the 28
//!   sites, and Google traded IDs with other ad exchanges 113 times on 11.
//!   Logins, embeds, payments and reCAPTCHA keep theirs.
//! - Global Privacy Control: `Sec-GPC: 1` on every request, and
//!   `navigator.globalPrivacyControl` in every frame ([`on_load_start`]).
//!
//! The last two change at once; CEF's IO thread reads them for each request
//! (`settings::live`).
//!
//! Also here: the address field shows a page's address without tracking
//! parameters, so it's copied without them ([`clean_url`]).

use crate::settings::{self, Settings, Toggle};
use cef::*;

/// The Chromium switches for what the settings hold back: (switch, value),
/// where `disable-features` adds to the list. A feature's name is its
/// constant's in Chromium without the `k` (`kAutofillServerCommunication`),
/// as `BASE_FEATURE` names them; each was checked in libcef.so's symbols,
/// and its requests gone from a net-log (2026-12-12).
pub fn switches(settings: &Settings) -> Vec<(&'static str, &'static str)> {
    let mut switches = Vec::new();
    for toggle in Toggle::GOOGLE_CALLS {
        if !settings.is_on(toggle) {
            continue;
        }
        match toggle {
            // omnibox's AimEligibilityService. Its server check alone
            // still went out at start; AimEnabled is AI Mode's kill switch.
            Toggle::NoAiModeCheck => {
                for feature in ["AimEnabled", "AimServerEligibilityEnabled", "AimServerRequestOnStartupEnabled"] {
                    switches.push(("disable-features", feature));
                }
            }
            Toggle::NoAutofillLookups => switches.push(("disable-features", "AutofillServerCommunication")),
            Toggle::NoNetworkClock => switches.push(("disable-features", "NetworkTimeServiceQuerying")),
            Toggle::NoReliabilityReports => switches.push(("disable-domain-reliability", "")),
            Toggle::NoLinkPings => switches.push(("no-pings", "")),
            Toggle::NoAdApis => {
                // Topics, Protected Audience (its auctions, and its API),
                // Attribution Reporting.
                for feature in [
                    "BrowsingTopics",
                    "Fledge",
                    "AdInterestGroupAPI",
                    "AttributionReporting",
                    "PrivacySandboxAdsAPIsOverride",
                ] {
                    switches.push(("disable-features", feature));
                }
            }
            _ => {}
        }
    }
    switches
}

/// Query parameters that only say where a link was shared or clicked, for
/// ads and analytics, by prefix where they end in `_`: Google's, Meta's,
/// Microsoft's, Mailchimp's, HubSpot's, Marketo's, TikTok's, X's, Yandex's.
const TRACKING_PARAMS: &[&str] = &[
    "utm_", "gclid", "gclsrc", "dclid", "gbraid", "wbraid", "gad_source", "srsltid", "_ga", "_gl", "fbclid",
    "igshid", "igsh", "msclkid", "mc_cid", "mc_eid", "_hsenc", "_hsmi", "__hsfp", "__hssc", "__hstc",
    "mkt_tok", "ttclid", "twclid", "yclid", "li_fat_id", "ref_src", "ref_url", "oly_anon_id", "oly_enc_id",
    "vero_id", "wickedid", "rb_clickid", "s_cid",
];

/// Parameters that track only on some sites, by the first part of the
/// site's name (Amazon's are many: amazon.de, amazon.co.uk): YouTube's and
/// Spotify's `si`, a share's ID, means something else elsewhere.
const TRACKING_PARAMS_ON: &[(&str, &[&str])] = &[
    ("youtube", &["si", "pp", "feature"]),
    ("youtu", &["si", "feature"]),
    ("spotify", &["si"]),
    ("amazon", &["tag", "ref", "ref_", "pd_rd_r", "pd_rd_w", "pd_rd_wg", "pf_rd_p", "pf_rd_r", "content-id"]),
];

/// `url` without tracking parameters (`TRACKING_PARAMS`); as it was if it
/// has none, or isn't a web address.
pub fn clean_url(url: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(url) else { return url.to_string() };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.query().is_none() {
        return url.to_string();
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let site = settings::site_of(&host);
    let brand = site.split('.').next().unwrap_or_default();
    let own: &[&str] = TRACKING_PARAMS_ON
        .iter()
        .find(|(name, _)| *name == brand)
        .map_or(&[], |(_, params)| params);
    let tracks = |name: &str| {
        TRACKING_PARAMS
            .iter()
            .any(|param| if param.ends_with('_') { name.starts_with(param) } else { name == *param })
            || own.contains(&name)
    };
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    let kept: Vec<_> = pairs.iter().filter(|(name, _)| !tracks(name)).collect();
    if kept.len() == pairs.len() {
        return url.to_string();
    }
    if kept.is_empty() {
        parsed.set_query(None);
    } else {
        parsed.query_pairs_mut().clear().extend_pairs(kept.iter().map(|(name, value)| (name, value)));
    }
    parsed.to_string()
}

/// Ad and analytics hosts, by registrable domain: Google's, and the ad
/// exchanges it synced IDs with on the 28 sites, with the other big ones
/// of their kind. Their requests are ads, measurements and ID syncs; no
/// site needs their cookies to work.
const AD_DOMAINS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "googletagservices.com",
    "googletagmanager.com",
    "google-analytics.com",
    "2mdn.net",
    "app-measurement.com",
    "adnxs.com",
    "adform.net",
    "adsrvr.org",
    "amazon-adsystem.com",
    "bidswitch.net",
    "casalemedia.com",
    "criteo.com",
    "criteo.net",
    "demdex.net",
    "dotomi.com",
    "everesttech.net",
    "mathtag.com",
    "onetag-sys.com",
    "openx.net",
    "outbrain.com",
    "pubmatic.com",
    "quantserve.com",
    "rlcdn.com",
    "rubiconproject.com",
    "scorecardresearch.com",
    "seedtag.com",
    "sharethrough.com",
    "smartadserver.com",
    "taboola.com",
    "3lift.com",
    "yieldmo.com",
];

/// Google's ad and analytics paths on its own hosts (`www.google.com`,
/// `adservice.google.com`, `analytics.google.com`, ...), where its other
/// paths (reCAPTCHA, sign-in, maps) need its cookies.
const GOOGLE_AD_PATHS: &[&str] = &["/pagead/", "/ads/", "/ccm/", "/rmkt/", "/g/collect", "/measurement/", "/ddm/"];

fn site(host: &str) -> &str {
    psl::domain_str(host).unwrap_or(host)
}

/// A page's host and site (its registrable domain), worked out once for
/// the many requests it makes.
pub struct Page {
    host: String,
    site: String,
}

impl Page {
    pub fn new(url: &str) -> Option<Page> {
        let url = url::Url::parse(url).ok()?;
        let host = url.host_str()?.to_string();
        let site = site(&host).to_string();
        Some(Page { host, site })
    }

    pub fn host(&self) -> &str {
        &self.host
    }
}

/// Whether a request to `url` from `page` goes without cookies: an ad or
/// analytics request, to a site other than the page's. For tests; the
/// request path parses once and calls `strips_cookies_url`.
#[cfg(test)]
pub fn strips_cookies(url: &str, page: &Page) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    strips_cookies_url(&url, page)
}

/// As `strips_cookies`, from an address parsed once by the caller.
pub fn strips_cookies_url(url: &url::Url, page: &Page) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let domain = site(host);
    if domain == page.site {
        return false;
    }
    let google = domain.starts_with("google.")
        && (host.starts_with("adservice.") || host.ends_with("analytics.google.com")
            || GOOGLE_AD_PATHS.iter().any(|path| url.path().starts_with(path)));
    google || AD_DOMAINS.contains(&domain)
}

// No cookies sent or saved.
wrap_cookie_access_filter! {
    pub struct NoCookies;

    impl CookieAccessFilter {
        fn can_send_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            0
        }

        fn can_save_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _response: Option<&mut Response>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            0
        }
    }
}

/// Whether requests say `Sec-GPC: 1`.
pub fn gpc() -> bool {
    settings::live(Toggle::Gpc)
}

/// Says `Sec-GPC: 1` on `request`.
pub fn mark(request: &mut Request) {
    request.set_header_by_name(Some(&"Sec-GPC".into()), Some(&"1".into()), 1);
}

/// The script that tells a frame starting to load about Global Privacy
/// Control, as Firefox and Brave do: `navigator.globalPrivacyControl` is
/// true. For `client::LoadScripts`.
pub fn load_script() -> Option<&'static str> {
    gpc().then_some(
        "Object.defineProperty(Navigator.prototype, 'globalPrivacyControl', \
         { get: () => true, configurable: true, enumerable: true });",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_tracking_from_addresses() {
        assert_eq!(
            clean_url("https://example.com/a?id=4&utm_source=x&utm_medium=y&fbclid=z#top"),
            "https://example.com/a?id=4#top"
        );
        assert_eq!(clean_url("https://example.com/?gclid=1"), "https://example.com/");
        assert_eq!(clean_url("https://youtu.be/abc?si=xyz&t=30"), "https://youtu.be/abc?t=30");
        assert_eq!(clean_url("https://www.amazon.de/dp/B01?tag=a-21&ref_=x"), "https://www.amazon.de/dp/B01");
        // `si` means something else elsewhere.
        assert_eq!(clean_url("https://example.com/?si=1"), "https://example.com/?si=1");
        // Nothing to clean, kept as it was, encoding included.
        assert_eq!(clean_url("https://example.com/?q=a+b"), "https://example.com/?q=a+b");
        assert_eq!(clean_url("brwsr://history/"), "brwsr://history/");
    }

    #[test]
    fn strips_only_third_party_ads() {
        let strips_cookies = |url, page| strips_cookies(url, &Page::new(page).unwrap());
        let page = "https://www.theverge.com/";
        assert!(strips_cookies("https://cm.g.doubleclick.net/pixel?x=1", page));
        assert!(strips_cookies("https://pixel.rubiconproject.com/sync", page));
        assert!(strips_cookies("https://www.google.com/pagead/1p-user-list/9260", page));
        assert!(strips_cookies("https://region1.analytics.google.com/g/collect?v=2", page));
        assert!(strips_cookies("https://adservice.google.dk/ddm/fls/z", page));
        // What sites need: reCAPTCHA, sign-in, fonts, maps.
        assert!(!strips_cookies("https://www.google.com/recaptcha/api2/anchor", page));
        assert!(!strips_cookies("https://accounts.google.com/gsi/client", page));
        assert!(!strips_cookies("https://www.google.com/maps/embed", page));
        assert!(!strips_cookies("https://cdn.theverge.com/x.js", page));
        // On Google's own sites, its ads are first-party.
        assert!(!strips_cookies("https://www.google.com/pagead/x", "https://www.google.com/search?q=a"));
        assert!(!strips_cookies("https://x.doubleclick.net/", "https://www.doubleclick.net/"));
        assert!(!strips_cookies("not a url", page));
    }

    #[test]
    fn switches_off_what_the_settings_hold_back() {
        let mut settings = Settings::in_memory();
        let all = switches(&settings);
        assert!(all.contains(&("disable-features", "AimServerEligibilityEnabled")));
        assert!(all.contains(&("disable-features", "AutofillServerCommunication")));
        assert!(all.contains(&("no-pings", "")));
        assert!(all.contains(&("disable-domain-reliability", "")));
        settings.set(Toggle::NoLinkPings, false);
        assert!(!switches(&settings).contains(&("no-pings", "")));
    }
}
