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
//! look up current information itself. The backend is Jina's search API
//! (POST with a JSON body, per https://docs.jina.ai); the EU beta endpoint
//! is the default so that infrastructure and data processing stay in EU
//! jurisdiction, and requests carry `DNT: 1` so Jina neither caches nor
//! tracks them (Jina also states it never trains on API traffic).
//!
//! The API key is read from the `JINA_API_KEY` environment variable, with
//! `jina_api_key` in `defaults.toml` as the fallback. Get a key for free:
//! https://jina.ai/?sui=apikey. Without a key the tool is simply not
//! attached and the model answers from its own knowledge.

use crate::bot_config;
use log::debug;
use rig_agent::AgentBuilder;
use rig_core::tool::{Tool, ToolContext};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Jina's EU search endpoint: all infrastructure and data processing
/// operations reside within EU jurisdiction. The general endpoint is
/// `https://s.jina.ai`; the EU host name from the docs (`eu.s.jina.ai`)
/// does not resolve, the working beta host is `eu-s-beta.jina.ai`.
pub const SEARCH_BASE_URL: &str = "https://eu-s-beta.jina.ai";
/// Per-result excerpt cap, so one verbose page cannot eat the whole budget.
const RESULT_CONTENT_CHARS: usize = 1500;
const MAX_RESULT_CHARS: usize = 6000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Model turns needed for a search exchange (query, searches, answer);
/// reasoning models may spend several calls before replying.
const MAX_TURNS_WITH_SEARCH: usize = 6;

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

/// A Jina-backed web search tool.
pub struct WebSearch {
    api_key: String,
}

impl WebSearch {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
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

    /// Renders the search API's `data` array as a compact, source-attributed
    /// block for the model context.
    fn format_results(data: &[Value]) -> String {
        let mut out = String::new();
        for (index, result) in data.iter().enumerate() {
            let title = str_field(result, "title");
            let url = str_field(result, "url");
            let description = str_field(result, "description");
            let content = str_field(result, "content").trim().to_string();
            out.push_str(&format!("[{}] Title: {title}\n", index + 1));
            if !url.is_empty() {
                out.push_str(&format!("    URL: {url}\n"));
            }
            if !description.is_empty() {
                out.push_str(&format!("    Snippet: {description}\n"));
            }
            if !content.is_empty() {
                let excerpt = Self::clamp_chars(&content, RESULT_CONTENT_CHARS);
                out.push_str(&format!("    Excerpt: {excerpt}\n"));
            }
            out.push('\n');
        }
        Self::truncate_for_context(out.trim_end())
    }
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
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
         and cite the sources in your reply."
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
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| WebSearchError(e.to_string()))?;
        let response = client
            .post(Self::search_endpoint())
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Accept", "application/json")
            .header("DNT", "1")
            .json(&serde_json::json!({ "q": args.query.trim() }))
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

/// Attaches the `web_search` tool to an agent builder when an API key is
/// configured; the returned builder allows the extra model turns a search
/// exchange needs. Without a key the builder is returned unchanged.
pub fn attach(builder: AgentBuilder) -> AgentBuilder {
    match api_key() {
        Some(key) => {
            debug!("attaching the web_search tool (Jina)");
            builder
                .tool(WebSearch::new(key))
                .default_max_turns(MAX_TURNS_WITH_SEARCH)
        }
        None => builder,
    }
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
}
