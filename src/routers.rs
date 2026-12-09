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
use anyhow::{Result, anyhow};
use rig_core::providers::openai::OpenAI;
use rig_core::providers::openai::wire::{OPENAI, OpenAIConfig};
use rig_core::providers::openrouter;

/// Base URL Eden AI's OpenAI-compatible surface is served under (the `/v3`
/// prefix is part of it, unlike OpenRouter's `/api/v1`).
pub const EDENAI_DEFAULT_BASE_URL: &str = "https://api.edenai.run/v3";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Router {
    OpenRouter,
    EdenAI,
}

impl Router {
    /// Splits a model reference `<router>/<model-id>` into its router and
    /// the bare model id. The router prefix is mandatory: `openrouter/...`
    /// selects OpenRouter and `edenai/...` selects Eden AI. Anything else
    /// (bare ids, unknown or empty prefixes) is rejected with an error that
    /// names the two valid prefixes.
    pub fn split_model_ref(model_ref: &str) -> Result<(Router, &str)> {
        match model_ref.split_once('/') {
            Some(("openrouter", rest)) if !rest.is_empty() => Ok((Router::OpenRouter, rest)),
            Some(("edenai", rest)) if !rest.is_empty() => Ok((Router::EdenAI, rest)),
            _ => Err(anyhow!(
                "invalid model reference {model_ref:?}: the router prefix is mandatory, \
                 use \"openrouter/<model-id>\" or \"edenai/<model-id>\""
            )),
        }
    }

    /// Returns the router named by a model reference.
    pub fn from_model_ref(model_ref: &str) -> Result<Router> {
        Self::split_model_ref(model_ref).map(|(router, _)| router)
    }

    /// Builds the rig client for this router.
    ///
    /// OpenRouter reads `OPENROUTER_API_KEY`. Eden AI reads `EDENAI_API_KEY`
    /// (falling back to `OPENAI_API_KEY`) and `EDENAI_BASE_URL` (falling back
    /// to `OPENAI_BASE_URL`, then to [`EDENAI_DEFAULT_BASE_URL`]). A missing
    /// key is only an error when the router is actually used.
    pub fn client(&self) -> Result<OpenAI> {
        match self {
            Router::OpenRouter => openrouter::from_env()
                .map_err(|e| anyhow!("failed to create the OpenRouter client: {e}")),
            Router::EdenAI => {
                let api_key = env_var_non_empty(["EDENAI_API_KEY", "OPENAI_API_KEY"]).ok_or_else(
                    || {
                        anyhow!(
                            "the edenai router needs EDENAI_API_KEY (or OPENAI_API_KEY as a fallback)"
                        )
                    },
                )?;
                let (base_url, source) = edenai_base_url_with_source();
                if let Some(invalid) = invalid_uri_char(&base_url) {
                    anyhow::bail!(
                        "the {source} value contains {invalid:?}, which cannot appear in a \
                         request URL (typical cause: stray quotes or whitespace pasted into an \
                         export; the value should be e.g. {EDENAI_DEFAULT_BASE_URL}). \
                         Resolved base URL: {base_url:?}"
                    );
                }
                let mut config = OpenAIConfig::with_key(&OPENAI, api_key);
                config.base_url = base_url;
                Ok(config.client())
            }
        }
    }
}

impl std::fmt::Display for Router {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Router::OpenRouter => write!(f, "openrouter"),
            Router::EdenAI => write!(f, "edenai"),
        }
    }
}

/// Returns the base URL of Eden AI's OpenAI-compatible surface, honouring
/// the `EDENAI_BASE_URL` and `OPENAI_BASE_URL` overrides (in that order).
pub fn edenai_base_url() -> String {
    edenai_base_url_with_source().0
}

/// Like [`edenai_base_url`], but also reports which env var supplied the
/// value (or the built-in default when neither override is set).
fn edenai_base_url_with_source() -> (String, &'static str) {
    if let Some(value) = env_var_non_empty(["EDENAI_BASE_URL"]) {
        return (value, "EDENAI_BASE_URL");
    }
    if let Some(value) = env_var_non_empty(["OPENAI_BASE_URL"]) {
        return (value, "OPENAI_BASE_URL");
    }
    (
        EDENAI_DEFAULT_BASE_URL.to_string(),
        "the built-in default base URL",
    )
}

/// Returns the first character that `http::Uri` rejects, for which reqwest
/// only reports the opaque "invalid uri character" error.
fn invalid_uri_char(url: &str) -> Option<char> {
    url.chars().find(|c| {
        c.is_control()
            || c.is_whitespace()
            || !c.is_ascii()
            || matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '}' | '|')
    })
}

fn env_var_non_empty<const N: usize>(names: [&str; N]) -> Option<String> {
    names
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_explicit_openrouter_prefix() {
        assert_eq!(
            Router::split_model_ref("openrouter/google/gemma-4-26b-a4b-it:nitro").unwrap(),
            (Router::OpenRouter, "google/gemma-4-26b-a4b-it:nitro")
        );
        assert_eq!(
            Router::split_model_ref(
                "openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b"
            )
            .unwrap(),
            (
                Router::OpenRouter,
                "nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b"
            )
        );
    }

    #[test]
    fn splits_edenai_prefix() {
        assert_eq!(
            Router::split_model_ref("edenai/gemma-4-26b-a4b-it").unwrap(),
            (Router::EdenAI, "gemma-4-26b-a4b-it")
        );
        assert_eq!(
            Router::split_model_ref("edenai/whisper-large-v3-turbo").unwrap(),
            (Router::EdenAI, "whisper-large-v3-turbo")
        );
        assert_eq!(
            Router::split_model_ref("edenai/~gpt-mini-latest").unwrap(),
            (Router::EdenAI, "~gpt-mini-latest")
        );
        // A provider scope inside the id (`vertex/...` pins the serving
        // provider on Eden AI's audio endpoints) is not the router prefix.
        assert_eq!(
            Router::split_model_ref("edenai/vertex/gemini-3.8-flash-lite-tts").unwrap(),
            (Router::EdenAI, "vertex/gemini-3.8-flash-lite-tts")
        );
    }

    #[test]
    fn unknown_prefixes_and_bare_ids_are_rejected() {
        for bad in [
            "deepseek/deepseek-v4.1-flash-1017",
            "google/gemma-4-26b-a4b-it:nitro",
            "nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b",
            "gemma-4-26b-a4b-it",
            "~gpt-mini-latest",
            "openrouter",
            "openrouter/",
            "edenai/",
            "",
        ] {
            let err = Router::split_model_ref(bad)
                .expect_err("the router prefix is mandatory")
                .to_string();
            assert!(
                err.contains("openrouter") && err.contains("edenai"),
                "{err}"
            );
            assert!(Router::from_model_ref(bad).is_err());
        }
    }

    #[test]
    fn from_model_ref_matches_split() {
        assert_eq!(
            Router::from_model_ref("edenai/tts-1").unwrap(),
            Router::EdenAI
        );
        assert_eq!(
            Router::from_model_ref("openrouter/openai/tts-1").unwrap(),
            Router::OpenRouter
        );
    }

    #[test]
    fn clean_base_urls_pass_uri_validation() {
        assert_eq!(invalid_uri_char(EDENAI_DEFAULT_BASE_URL), None);
        assert_eq!(invalid_uri_char("https://api.eu.edenai.run/v3"), None);
        assert_eq!(invalid_uri_char("http://localhost:8080/v3"), None);
    }

    #[test]
    fn broken_base_urls_report_the_offending_character() {
        assert_eq!(invalid_uri_char("\"https://api.edenai.run/v3\""), Some('"'));
        assert_eq!(invalid_uri_char(" https://api.edenai.run/v3"), Some(' '));
        assert_eq!(invalid_uri_char("https://api.edenai.run/v3\r"), Some('\r'));
        assert_eq!(invalid_uri_char("https://api.edenai.run/v3\n"), Some('\n'));
        assert_eq!(invalid_uri_char("https://api.edénai.run/v3"), Some('é'));
    }
}
