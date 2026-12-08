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
//! Client-side web search tool.
//!
//! Registers a `web_search` tool on every conversation so the model can
//! look up current information itself. Two backends are available,
//! selected by `search_backend` in `defaults.toml`:
//!
//! - `local` (default): direct DuckDuckGo Lite scraping (`crate::ddg`),
//!   with per-request identity randomization, inter-search pacing, and
//!   explicit bot-check detection, so throttling is never mistaken for
//!   an empty result set. No API key, and no third-party search service
//!   ever sees the queries.
//! - `jina`: Jina's search API (POST with a JSON body, per
//!   https://docs.jina.ai). The EU beta endpoint is the default so that
//!   infrastructure and data processing stay in EU jurisdiction, and
//!   requests carry `DNT: 1` so Jina neither caches nor tracks them
//!   (Jina also states it never trains on API traffic). Jina returns
//!   richer per-result page excerpts than the SERP snippets of the local
//!   backend. Requires a key: https://jina.ai/?sui=apikey.
//!
//! Jina key resolution: the `JINA_API_KEY` environment variable wins
//! over `jina_api_key` in `defaults.toml`. With no configuration at all
//! the tool attaches with the local backend, which needs no key.
//!
//! Searches within one exchange share a hard 30 s wall-clock cap: each
//! search runs under a timeout bounded by the remaining budget, so the
//! cumulative search time of an exchange never exceeds the limit, and a
//! search cut off by it (as well as any call after it) returns an
//! "answer now" instruction instead of results. This caps the
//! worst-case latency of slow backends (Jina takes ~10-15 s per search,
//! the local one ~1-2 s); the turn cap remains the loop guard. The
//! budget resets after an idle gap, which marks the next user message.

use crate::bot_config;
use crate::ddg::{DdgError, DdgResult, DdgSearch};
use log::{debug, warn};
use rig_agent::AgentBuilder;
use rig_core::tool::{Tool, ToolContext};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Jina's EU search endpoint: all infrastructure and data processing
/// operations reside within EU jurisdiction. The general endpoint is
/// `https://s.jina.ai`; the EU host name from the docs (`eu.s.jina.ai`)
/// does not resolve, the working beta host is `eu-s-beta.jina.ai`.
pub const SEARCH_BASE_URL: &str = "https://eu-s-beta.jina.ai";
/// Per-result excerpt cap, so one verbose page cannot eat the whole budget.
const RESULT_CONTENT_CHARS: usize = 1500;
const MAX_RESULT_CHARS: usize = 6000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Results requested from the local DDG backend.
const DDG_MAX_RESULTS: usize = 8;
/// Model turns needed for a search exchange (query, searches, answer);
/// reasoning models may spend several calls before replying, and hard
/// queries can take a few reformulations before the model settles on an
/// answer. Generous, because a turn is only consumed when the model
/// actually responds.
const MAX_TURNS_WITH_SEARCH: usize = 12;
/// Hard wall-clock cap on the search time of one exchange: each search
/// is bounded by the remaining budget, so cumulative search time never
/// exceeds it. Fits 2-3 Jina searches or ~20 local ones.
const SEARCH_TIME_BUDGET: Duration = Duration::from_secs(30);
/// Idle gap that resets the search-time budget, marking the next user
/// message. Must cover answer generation time, which can be slow for
/// reasoning models.
const SEARCH_IDLE_RESET: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub struct WebSearchError(String);

impl std::fmt::Display for WebSearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "web search failed: {}", self.0)
    }
}

impl std::error::Error for WebSearchError {}

#[derive(Deserialize)]
pub struct WebSearchArgs {
    query: String,
}

/// Per-exchange search-time budget. A search is admitted while the
/// accumulated time stays under the limit, and runs under a timeout
/// bounded by the remaining budget, so the cumulative search time of an
/// exchange never exceeds the limit. The accumulator resets after an
/// idle gap (the next user message); time is only charged for searches
/// that were actually attempted, so refusals are free.
struct SearchBudget {
    limit: Duration,
    idle_reset: Duration,
    spent: Duration,
    last_activity: Option<Instant>,
}

impl SearchBudget {
    fn new(limit: Duration, idle_reset: Duration) -> Self {
        Self {
            limit,
            idle_reset,
            spent: Duration::ZERO,
            last_activity: None,
        }
    }

    /// Whether another search may start at `now`; lazily resets the
    /// accumulator after the idle gap.
    fn can_search(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last_activity
            && now.duration_since(last) >= self.idle_reset
        {
            self.spent = Duration::ZERO;
        }
        self.spent < self.limit
    }

    /// Time left in the budget; call once `can_search` admitted a search.
    fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.spent)
    }

    /// Charges an attempted search that ended at `now` after `elapsed`.
    fn record(&mut self, elapsed: Duration, now: Instant) {
        self.spent += elapsed;
        self.last_activity = Some(now);
    }
}

/// The configured search backend.
enum Backend {
    /// Direct DuckDuckGo Lite scraping.
    Local(DdgSearch),
    /// Jina's search API.
    Jina { api_key: String },
}

/// A web search tool with a pluggable backend.
pub struct WebSearch {
    backend: Backend,
    budget: Mutex<SearchBudget>,
}

impl WebSearch {
    /// Builds the local DDG backend (no API key required).
    pub fn local() -> Result<Self, WebSearchError> {
        let ddg = DdgSearch::new().map_err(|e| WebSearchError(e.to_string()))?;
        Ok(Self {
            backend: Backend::Local(ddg),
            budget: Mutex::new(SearchBudget::new(SEARCH_TIME_BUDGET, SEARCH_IDLE_RESET)),
        })
    }

    /// Builds the Jina-backed backend.
    pub fn jina(api_key: impl Into<String>) -> Self {
        Self {
            backend: Backend::Jina {
                api_key: api_key.into(),
            },
            budget: Mutex::new(SearchBudget::new(SEARCH_TIME_BUDGET, SEARCH_IDLE_RESET)),
        }
    }

    fn search_endpoint() -> String {
        format!(
            "{}/",
            std::env::var("JINA_SEARCH_BASE_URL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| SEARCH_BASE_URL.to_string())
                .trim_end_matches('/')
        )
    }

    /// Cuts `text` to at most `max` bytes without splitting a character.
    fn clamp_chars(text: &str, max: usize) -> &str {
        if text.len() <= max {
            return text;
        }
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }

    fn truncate_for_context(text: &str) -> String {
        if text.len() <= MAX_RESULT_CHARS {
            return text.to_string();
        }
        format!(
            "{}\n[results truncated]",
            Self::clamp_chars(text, MAX_RESULT_CHARS)
        )
    }

    /// Renders one result as a compact, source-attributed block.
    fn render_entry(
        index: usize,
        title: &str,
        url: &str,
        snippet: &str,
        excerpt: Option<&str>,
    ) -> String {
        let mut out = format!("[{index}] Title: {title}\n");
        if !url.is_empty() {
            out.push_str(&format!("    URL: {url}\n"));
        }
        if !snippet.is_empty() {
            out.push_str(&format!("    Snippet: {snippet}\n"));
        }
        if let Some(excerpt) = excerpt.filter(|value| !value.is_empty()) {
            let excerpt = Self::clamp_chars(excerpt, RESULT_CONTENT_CHARS);
            out.push_str(&format!("    Excerpt: {excerpt}\n"));
        }
        out
    }

    /// Renders the DDG results for the model context.
    fn format_local_results(results: &[DdgResult]) -> String {
        let mut out = String::new();
        for (index, result) in results.iter().enumerate() {
            out.push_str(&Self::render_entry(
                index + 1,
                &result.title,
                &result.url,
                result.snippet.trim(),
                None,
            ));
            out.push('\n');
        }
        Self::truncate_for_context(out.trim_end())
    }

    /// Renders the Jina search API's `data` array as a compact, source-attributed
    /// block for the model context.
    fn format_results(data: &[Value]) -> String {
        let mut out = String::new();
        for (index, result) in data.iter().enumerate() {
            let title = str_field(result, "title");
            let url = str_field(result, "url");
            let description = str_field(result, "description");
            let content = str_field(result, "content").trim().to_string();
            let excerpt = if content.is_empty() {
                None
            } else {
                Some(content.as_str())
            };
            out.push_str(&Self::render_entry(
                index + 1,
                &title,
                &url,
                &description,
                excerpt,
            ));
            out.push('\n');
        }
        Self::truncate_for_context(out.trim_end())
    }

    /// The guidance message handed to the model when this exchange's
    /// search-time budget is spent.
    fn exhausted_notice() -> String {
        "The web search time budget for this question is exhausted. ".to_string()
            + "Do not search again: answer now using the information already "
            + "gathered, and clearly state what could not be verified."
    }

    /// The time a new search may still run, or `None` when this
    /// exchange's search-time budget is spent.
    fn admit_search(&self) -> Option<Duration> {
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !budget.can_search(Instant::now()) {
            return None;
        }
        Some(budget.remaining())
    }

    fn charge_search_time(&self, elapsed: Duration) {
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget.record(elapsed, Instant::now());
    }

    /// Runs the query through the configured backend and renders the
    /// results for the model context. The search runs under a timeout
    /// bounded by the remaining exchange budget; a cut-off search (and
    /// any later one) tells the model to answer with what it has.
    async fn search(&self, query: &str) -> Result<String, WebSearchError> {
        let Some(remaining) = self.admit_search() else {
            debug!("web_search budget spent; instructing the model to answer");
            return Ok(Self::exhausted_notice());
        };
        let started = Instant::now();
        let attempt = async {
            match &self.backend {
                Backend::Local(ddg) => self.search_ddg(ddg, query).await,
                Backend::Jina { api_key } => self.search_jina(api_key, query).await,
            }
        };
        let result = match tokio::time::timeout(remaining, attempt).await {
            Ok(inner) => inner,
            Err(_) => {
                debug!("web_search budget exhausted mid-search; instructing the model to answer");
                Ok(Self::exhausted_notice())
            }
        };
        self.charge_search_time(started.elapsed());
        result
    }

    /// Runs one DDG Lite query and renders it. A rate-limited machine
    /// yields an explicit notice so the model stops searching instead of
    /// mistaking throttling for an empty result set.
    async fn search_ddg(&self, ddg: &DdgSearch, query: &str) -> Result<String, WebSearchError> {
        match ddg.search(query, DDG_MAX_RESULTS).await {
            Ok(results) if results.is_empty() => {
                Ok("The web search returned no results.".to_string())
            }
            Ok(results) => Ok(Self::format_local_results(&results)),
            Err(DdgError::RateLimited) => {
                debug!("ddg is rate-limiting this machine; telling the model to fall back");
                Ok(
                    "The web search is temporarily rate-limited. Do not search again: \
                     answer from your own knowledge, and clearly state that current \
                     information could not be verified."
                        .to_string(),
                )
            }
            Err(error) => Err(WebSearchError(error.to_string())),
        }
    }

    async fn search_jina(&self, api_key: &str, query: &str) -> Result<String, WebSearchError> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| WebSearchError(e.to_string()))?;
        let response = client
            .post(Self::search_endpoint())
            .header("Authorization", format!("Bearer {api_key}"))
            .header("Accept", "application/json")
            .header("DNT", "1")
            .json(&serde_json::json!({ "q": query.trim() }))
            .send()
            .await
            .map_err(|e| WebSearchError(e.to_string()))?;
        if !response.status().is_success() {
            return Err(WebSearchError(format!(
                "search API returned status {}",
                response.status()
            )));
        }
        let body = response
            .text()
            .await
            .map_err(|e| WebSearchError(e.to_string()))?;
        match serde_json::from_str::<Value>(&body) {
            Ok(document) => {
                let data = document
                    .get("data")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if data.is_empty() {
                    Ok("The web search returned no results.".to_string())
                } else {
                    Ok(Self::format_results(data))
                }
            }
            // Non-JSON replies still carry usable SERP text.
            Err(_) => Ok(Self::truncate_for_context(&body)),
        }
    }
}

impl Tool for WebSearch {
    const NAME: &'static str = "web_search";
    type Args = WebSearchArgs;
    type Output = String;
    type Error = WebSearchError;

    fn description(&self) -> String {
        "Searches the web and returns the top results with source URLs and \
         excerpts. Use it whenever the answer may depend on recent or \
         current information (news, prices, releases, results, schedules), \
         and cite the sources in your reply. Use at most three searches per \
         question: refine the query instead of repeating it, and if the \
         results stay inconclusive, answer with what you found and say what \
         could not be confirmed rather than searching again."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The web search query"
                }
            },
            "required": ["query"]
        })
    }

    async fn call(
        &self,
        _ctx: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        self.search(&args.query).await
    }
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The kind of search backend named by the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Local,
    Jina,
}

/// Parses the `search_backend` config value; `None` or empty selects the
/// default (local). Unknown values produce an error naming the valid ones.
fn parse_backend_choice(value: Option<&str>) -> Result<Option<BackendKind>, String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some("local") => Ok(Some(BackendKind::Local)),
        Some("jina") => Ok(Some(BackendKind::Jina)),
        Some(other) => Err(format!(
            "unknown search_backend '{other}' (expected \"local\" or \"jina\")"
        )),
    }
}

fn search_backend_from_config() -> Option<String> {
    bot_config::get_conf()
        .ok()
        .and_then(|config| config.search_backend)
}

/// Resolves the search API key: `JINA_API_KEY` wins over the
/// `jina_api_key` config value; empty values count as unset.
fn resolve_api_key(env_value: Option<&str>, config_value: Option<&str>) -> Option<String> {
    env_value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            config_value
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .map(str::to_string)
}

fn api_key_from_config() -> Option<String> {
    bot_config::get_conf()
        .ok()
        .and_then(|config| config.jina_api_key)
}

/// Returns the configured search API key, if any.
pub fn api_key() -> Option<String> {
    resolve_api_key(
        std::env::var("JINA_API_KEY").ok().as_deref(),
        api_key_from_config().as_deref(),
    )
}

/// Attaches the `web_search` tool to an agent builder, choosing the
/// backend from `search_backend` in `defaults.toml` (`"local"` by
/// default; `"jina"` requires an API key). The returned builder allows
/// the extra model turns a search exchange needs. When the tool cannot
/// be constructed, the builder is returned unchanged and the reason is
/// logged.
pub fn attach(builder: AgentBuilder) -> AgentBuilder {
    let requested = search_backend_from_config();
    let choice = match parse_backend_choice(requested.as_deref()) {
        Ok(choice) => choice,
        Err(message) => {
            warn!("{message}; the web_search tool is disabled");
            return builder;
        }
    };
    let search = match choice.unwrap_or(BackendKind::Local) {
        BackendKind::Local => {
            if choice.is_none() && api_key().is_some() {
                debug!(
                    "jina_api_key is configured but search_backend is unset; \
                     using the default local backend (set search_backend = \"jina\" to use Jina)"
                );
            }
            match WebSearch::local() {
                Ok(search) => search,
                Err(error) => {
                    warn!(
                        "local search backend unavailable ({error}); the web_search tool is disabled"
                    );
                    return builder;
                }
            }
        }
        BackendKind::Jina => match api_key() {
            Some(key) => WebSearch::jina(key),
            None => {
                warn!(
                    "search_backend = \"jina\" but no API key is configured \
                     (jina_api_key or JINA_API_KEY); the web_search tool is disabled"
                );
                return builder;
            }
        },
    };
    debug!("attaching the web_search tool");
    builder
        .tool(search)
        .default_max_turns(MAX_TURNS_WITH_SEARCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn posts_to_the_configured_search_endpoint() {
        assert_eq!(WebSearch::search_endpoint(), format!("{SEARCH_BASE_URL}/"));
    }

    #[test]
    fn formats_results_with_sources_and_excerpts() {
        let data = vec![
            json!({
                "title": "The Linux Kernel Archives",
                "url": "https://www.kernel.org/",
                "description": "Official site of the Linux kernel",
                "content": "protocol location\nhttps://www.kernel.org/pub/\nmore text"
            }),
            json!({"title": "No url here", "content": "   "}),
        ];
        let formatted = WebSearch::format_results(&data);
        assert!(formatted.contains("[1] Title: The Linux Kernel Archives"));
        assert!(formatted.contains("    URL: https://www.kernel.org/"));
        assert!(formatted.contains("    Snippet: Official site"));
        assert!(formatted.contains("    Excerpt: protocol location"));
        assert!(formatted.contains("[2] Title: No url here"));
        let tail = formatted.split("[2]").nth(1).unwrap_or_default();
        assert!(!tail.contains("    URL:"));
        assert!(formatted.matches("Excerpt").count() == 1);
    }

    #[test]
    fn formats_local_results_with_snippets() {
        let results = vec![
            DdgResult {
                title: "The Linux Kernel Archives".to_string(),
                url: "https://www.kernel.org/".to_string(),
                snippet: "Official site of the Linux kernel".to_string(),
            },
            DdgResult {
                title: "No snippet here".to_string(),
                url: "https://example.org/".to_string(),
                snippet: String::new(),
            },
        ];
        let formatted = WebSearch::format_local_results(&results);
        assert!(formatted.contains("[1] Title: The Linux Kernel Archives"));
        assert!(formatted.contains("    URL: https://www.kernel.org/"));
        assert!(formatted.contains("    Snippet: Official site of the Linux kernel"));
        assert!(formatted.contains("[2] Title: No snippet here"));
        assert!(formatted.contains("    URL: https://example.org/"));
        let tail = formatted.split("[2]").nth(1).unwrap_or_default();
        assert!(!tail.contains("    Snippet:"));
        assert!(!formatted.contains("Excerpt"));
    }

    #[test]
    fn clamps_on_char_boundaries() {
        assert_eq!(WebSearch::clamp_chars("short", 10), "short");
        assert_eq!(WebSearch::clamp_chars("abc", 2), "ab");
        let long = "é".repeat(50);
        assert_eq!(WebSearch::clamp_chars(&long, 21).chars().count(), 10);
    }

    #[test]
    fn truncates_long_results_with_marker() {
        assert_eq!(WebSearch::truncate_for_context("short"), "short");
        let long = "é".repeat(MAX_RESULT_CHARS + 10);
        let truncated = WebSearch::truncate_for_context(&long);
        assert!(truncated.ends_with("\n[results truncated]"));
        assert!(truncated.len() <= MAX_RESULT_CHARS + "\n[results truncated]".len());
    }

    #[test]
    fn resolves_key_env_over_config_and_ignores_empty() {
        assert_eq!(
            resolve_api_key(Some("env-key"), Some("config-key")),
            Some("env-key".to_string())
        );
        assert_eq!(
            resolve_api_key(Some("  "), Some("config-key")),
            Some("config-key".to_string())
        );
        assert_eq!(resolve_api_key(Some(""), Some("  ")), None);
        assert_eq!(resolve_api_key(None, None), None);
    }

    #[test]
    fn budget_admits_until_limit_then_resets_after_idle() {
        let mut budget = SearchBudget::new(Duration::from_secs(45), Duration::from_secs(120));
        let t0 = Instant::now();
        assert!(budget.can_search(t0));
        budget.record(Duration::from_secs(20), t0);
        assert!(budget.can_search(t0 + Duration::from_secs(1)));
        budget.record(Duration::from_secs(20), t0 + Duration::from_secs(1));
        assert!(budget.can_search(t0 + Duration::from_secs(2)));
        budget.record(Duration::from_secs(20), t0 + Duration::from_secs(2));
        assert!(!budget.can_search(t0 + Duration::from_secs(3)));
        assert!(!budget.can_search(t0 + Duration::from_secs(60)));
        assert!(budget.can_search(t0 + Duration::from_secs(123)));
        assert!(budget.can_search(t0 + Duration::from_secs(124)));
    }

    #[test]
    fn budget_refuses_at_exact_limit_and_charges_only_attempts() {
        let mut budget = SearchBudget::new(Duration::from_secs(45), Duration::from_secs(120));
        let t0 = Instant::now();
        budget.record(Duration::from_secs(45), t0);
        assert!(!budget.can_search(t0 + Duration::from_secs(1)));
        assert!(budget.can_search(t0 + Duration::from_secs(120)));
    }

    #[tokio::test]
    async fn spent_budget_returns_answer_now_notice_without_searching() {
        let search = WebSearch::jina("unused-key");
        {
            let mut budget = search.budget.lock().unwrap();
            budget.spent = SEARCH_TIME_BUDGET;
            budget.last_activity = Some(Instant::now());
        }
        let text = search
            .search("anything")
            .await
            .expect("budget-exhausted call is not an error");
        assert!(text.contains("time budget"));
        assert!(text.contains("answer now"));
    }

    #[test]
    fn parses_backend_choices() {
        assert_eq!(parse_backend_choice(None), Ok(None));
        assert_eq!(parse_backend_choice(Some("  ")), Ok(None));
        assert_eq!(
            parse_backend_choice(Some("local")),
            Ok(Some(BackendKind::Local))
        );
        assert_eq!(
            parse_backend_choice(Some(" jina ")),
            Ok(Some(BackendKind::Jina))
        );
        let error = parse_backend_choice(Some("bing")).unwrap_err();
        assert!(error.contains("bing"));
        assert!(error.contains("local"));
        assert!(error.contains("jina"));
    }

    #[tokio::test]
    #[ignore = "queries real search engines over the network"]
    async fn live_local_search_returns_results() {
        let search = WebSearch::local().expect("local backend builds");
        let output = search
            .search("rust tokio async tutorial")
            .await
            .expect("search succeeds");
        println!("{output}");
        assert!(output.contains("Title:"));
    }

    #[tokio::test]
    #[ignore = "queries real search engines over the network"]
    async fn live_ddg_probe_reports_outcome() {
        let ddg = DdgSearch::new().expect("client builds");
        for query in ["rust tokio async tutorial", "prossime date concerti CSI"] {
            let started = Instant::now();
            match ddg.search(query, 8).await {
                Ok(results) => println!(
                    "ddg [{query}]: {} results in {:.2?}; first: {:?}",
                    results.len(),
                    started.elapsed(),
                    results.first().map(|r| &r.title)
                ),
                Err(error) => println!("ddg [{query}]: {error} after {:.2?}", started.elapsed()),
            }
        }
    }
}
