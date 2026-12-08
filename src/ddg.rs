/**************************************************************************
  Copyright 2026 Francesco Versaci (https://github.com/fversaci/)

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU Affero General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU Affero General Public License for more details.

  You should have received a copy of the GNU Affero General Public License
  along with this program.  If not, see <https://www.gnu.org/licenses/>.
**************************************************************************/
//! DuckDuckGo Lite search client.
//!
//! Scrapes `lite.duckduckgo.com/lite/`, the plain-HTML endpoint that is
//! the most forgiving of the DDG frontends. Requests mimic a browser
//! top-level navigation and randomize identity per request (user agent
//! and accept-language drawn from small pools), consecutive searches are
//! spaced by a random gap, and DDG's bot-check interstitials (HTTP 202
//! or anomaly markers in a 200 body) are reported as an explicit
//! rate-limit outcome instead of being parsed into a silent "no
//! results". These are the anti-blocking techniques proven in daily use
//! by the Crush CLI's search tool, reimplemented natively.

use rand::RngExt;
use scraper::{Html, Selector};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DDG_LITE_URL: &str = "https://lite.duckduckgo.com/lite/?q=";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Body markers of the bot-detection page DDG serves (with HTTP 200)
/// once a client trips its rate limiter; parsing it yields zero results,
/// which would masquerade as "the query found nothing".
const ANOMALY_MARKERS: &[&str] = &[
    "anomaly-modal",
    "/anomaly.js",
    "Unfortunately, bots use DuckDuckGo too",
];

/// Minimum spacing between consecutive searches: a random 0.5-2 s gap,
/// so repeated calls do not hammer DDG from a single identity.
const MIN_SEARCH_GAP_MS: u64 = 500;
const SEARCH_GAP_JITTER_MS: u64 = 1500;

const USER_AGENTS: &[&str] = &[
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:132.0) Gecko/20100101 Firefox/132.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:133.0) Gecko/20100101 Firefox/133.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Safari/605.1.15",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
];

const ACCEPT_LANGUAGES: &[&str] = &[
    "en-US,en;q=0.9",
    "en-US,en;q=0.9,es;q=0.8",
    "en-GB,en;q=0.9,en-US;q=0.8",
    "en-US,en;q=0.5",
    "en-CA,en;q=0.9,en-US;q=0.8",
];

/// One search hit: title, destination URL and snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdgResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// Why a search returned nothing usable.
#[derive(Debug)]
pub enum DdgError {
    /// DDG is throttling this machine; retrying now only prolongs it.
    RateLimited,
    /// Any other failure (transport, unexpected status, parse errors).
    Failed(String),
}

impl std::fmt::Display for DdgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited => write!(f, "duckduckgo is rate-limiting this machine"),
            Self::Failed(message) => write!(f, "duckduckgo search failed: {message}"),
        }
    }
}

impl std::error::Error for DdgError {}

/// Last search instant, shared by every client in the process so that
/// separate conversations still pace each other.
static LAST_SEARCH: Mutex<Option<Instant>> = Mutex::new(None);

/// Waits out the random inter-search gap, then records `now` as the
/// most recent search time.
fn pace_search() {
    let wait = {
        let mut last = LAST_SEARCH
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let min_gap = Duration::from_millis(
            MIN_SEARCH_GAP_MS + rand::rng().random_range(0..SEARCH_GAP_JITTER_MS),
        );
        let wait = last
            .map(|previous| min_gap.saturating_sub(previous.elapsed()))
            .unwrap_or(Duration::ZERO);
        *last = Some(Instant::now());
        wait
    };
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

/// Rewrites DDG's redirect links (`//duckduckgo.com/l/?uddg=<encoded>`)
/// to their destination; anything else is returned unchanged.
fn clean_url(raw_url: &str) -> String {
    const PREFIX: &str = "//duckduckgo.com/l/?uddg=";
    let Some(encoded) = raw_url.strip_prefix(PREFIX) else {
        return raw_url.to_string();
    };
    let encoded = encoded.split('&').next().unwrap_or(encoded);
    urlencoding::decode(encoded)
        .map(|value| value.into_owned())
        .unwrap_or_else(|_| raw_url.to_string())
}

/// Parses a lite results page into at most `max_results` hits. The two
/// element classes interleave in document order: a `result-link` anchor
/// opens a new result, the next `result-snippet` cell fills its snippet.
fn parse_results(html: &str, max_results: usize) -> Vec<DdgResult> {
    let document = Html::parse_document(html);
    let selector = Selector::parse("a.result-link, td.result-snippet").expect("selector is static");
    let mut results = Vec::new();
    for matched in document.select(&selector) {
        if results.len() >= max_results {
            break;
        }
        let element = matched.value();
        if element.name() == "a" {
            let url = clean_url(element.attr("href").unwrap_or_default());
            if url.is_empty() {
                continue;
            }
            results.push(DdgResult {
                title: matched.text().collect::<String>().trim().to_string(),
                url,
                snippet: String::new(),
            });
        } else if let Some(last) = results.last_mut() {
            last.snippet = matched.text().collect::<String>().trim().to_string();
        }
    }
    results
}

/// Whether the body is DDG's anomaly (bot-check) page.
fn is_anomaly_page(body: &str) -> bool {
    ANOMALY_MARKERS.iter().any(|marker| body.contains(marker))
}

/// A searchable DDG Lite client.
pub struct DdgSearch {
    http: reqwest::Client,
}

impl DdgSearch {
    pub fn new() -> Result<Self, DdgError> {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|error| DdgError::Failed(error.to_string()))?;
        Ok(Self { http })
    }

    /// Browser-navigation headers with a per-request random identity.
    fn randomized_headers(&self) -> reqwest::header::HeaderMap {
        use reqwest::header::{HeaderMap, HeaderValue};
        let pick = |pool: &[&str]| {
            HeaderValue::from_str(pool[rand::rng().random_range(0..pool.len())])
                .unwrap_or(HeaderValue::from_static("en-US,en;q=0.9"))
        };
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::USER_AGENT, pick(USER_AGENTS));
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static(
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            ),
        );
        headers.insert(reqwest::header::ACCEPT_LANGUAGE, pick(ACCEPT_LANGUAGES));
        // Uncompressed bodies keep the anomaly-page detection simple.
        headers.insert(
            reqwest::header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        headers.insert(
            reqwest::header::CONNECTION,
            HeaderValue::from_static("keep-alive"),
        );
        headers.insert("Upgrade-Insecure-Requests", HeaderValue::from_static("1"));
        headers.insert("Sec-Fetch-Dest", HeaderValue::from_static("document"));
        headers.insert("Sec-Fetch-Mode", HeaderValue::from_static("navigate"));
        headers.insert("Sec-Fetch-Site", HeaderValue::from_static("none"));
        headers.insert("Sec-Fetch-User", HeaderValue::from_static("?1"));
        headers.insert("Cache-Control", HeaderValue::from_static("max-age=0"));
        if rand::rng().random_range(0..2) == 0 {
            headers.insert("DNT", HeaderValue::from_static("1"));
        }
        headers
    }

    /// Runs one query, returning at most `max_results` hits.
    pub async fn search(
        &self,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<DdgResult>, DdgError> {
        pace_search();
        let response = self
            .http
            .get(format!(
                "{DDG_LITE_URL}{}",
                urlencoding::encode(query.trim())
            ))
            .headers(self.randomized_headers())
            .send()
            .await
            .map_err(|error| DdgError::Failed(error.to_string()))?;
        // A 202 is DDG's anomaly-challenge interstitial, not a result page.
        if response.status() == reqwest::StatusCode::ACCEPTED {
            return Err(DdgError::RateLimited);
        }
        if !response.status().is_success() {
            return Err(DdgError::Failed(format!("status {}", response.status())));
        }
        let body = response
            .text()
            .await
            .map_err(|error| DdgError::Failed(error.to_string()))?;
        if is_anomaly_page(&body) {
            return Err(DdgError::RateLimited);
        }
        Ok(parse_results(&body, max_results))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"<html><body>
<table>
  <tr><td>1</td><td><a rel="nofollow" class="result-link" href="https://www.kernel.org/">The Linux Kernel Archives</a></td></tr>
  <tr class="result-snippet"><td>&nbsp;</td><td class="result-snippet">Official site of the Linux kernel &amp; distributions</td></tr>
  <tr><td>2</td><td><a rel="nofollow" class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2Fbook%2F&amp;rut=abc">The Rust Book</a></td></tr>
  <tr class="result-snippet"><td>&nbsp;</td><td class="result-snippet">Learn Rust</td></tr>
  <tr><td>3</td><td><a rel="nofollow" class="result-link" href="https://example.org/no-snippet">Bare result</a></td></tr>
</table>
</body></html>"#;

    const ANOMALY: &str = r#"<html><body><div id="anomaly-modal"></div>
    <script src="/anomaly.js"></script>
    <p>Unfortunately, bots use DuckDuckGo too.</p></body></html>"#;

    #[test]
    fn parses_results_in_document_order() {
        let results = parse_results(FIXTURE, 10);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].title, "The Linux Kernel Archives");
        assert_eq!(results[0].url, "https://www.kernel.org/");
        assert_eq!(
            results[0].snippet,
            "Official site of the Linux kernel & distributions"
        );
        assert_eq!(results[1].url, "https://doc.rust-lang.org/book/");
        assert_eq!(results[1].snippet, "Learn Rust");
        assert_eq!(results[2].title, "Bare result");
        assert!(results[2].snippet.is_empty());
    }

    #[test]
    fn caps_results_at_max() {
        let results = parse_results(FIXTURE, 2);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn empty_page_yields_no_results() {
        assert!(parse_results("<html><body></body></html>", 10).is_empty());
    }

    #[test]
    fn detects_anomaly_pages() {
        assert!(is_anomaly_page(ANOMALY));
        assert!(!is_anomaly_page(FIXTURE));
    }

    #[test]
    fn cleans_ddg_redirect_urls() {
        assert_eq!(
            clean_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2F&rut=x"),
            "https://doc.rust-lang.org/"
        );
        assert_eq!(
            clean_url("https://www.kernel.org/"),
            "https://www.kernel.org/"
        );
        assert_eq!(clean_url("//duckduckgo.com/l/?uddg=%E9%B9%85&rut=1"), "鹅");
    }

    #[test]
    fn header_pools_are_non_empty_and_valid() {
        assert!(USER_AGENTS.len() > 5);
        assert!(ACCEPT_LANGUAGES.len() > 2);
        let headers = DdgSearch::new().unwrap().randomized_headers();
        assert!(headers.get(reqwest::header::USER_AGENT).is_some());
        assert!(headers.get("Sec-Fetch-Dest").is_some());
    }
}
