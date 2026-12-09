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
use crate::routers::{Router, edenai_base_url};
use anyhow::{Context, Result};
use serde::Deserialize;

const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models?output_modalities=speech";

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Debug, Deserialize)]
struct ModelEntry {
    id: String,
    #[serde(default)]
    supported_voices: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct EdenListResponse {
    data: Vec<serde_json::Value>,
}

/// Returns the list of voices supported by the given TTS model reference
/// (`openrouter/<model-id>` or `edenai/<model-id>`; the router prefix is
/// mandatory). On Eden AI the model id may additionally name a serving
/// provider, `edenai/<provider>/<model-id>` (e.g.
/// `edenai/vertex/gemini-3.8-flash-lite-tts`), to list the voices of that
/// provider's endpoint.
///
/// Returns an empty list when the model exists but publishes no voices
/// (e.g. voice-cloning models, or Eden models with no registered voices).
pub async fn supported_tts_voices(model_ref: &str) -> Result<Vec<String>> {
    let (router, model) = Router::split_model_ref(model_ref)?;
    match router {
        Router::OpenRouter => {
            let models = openrouter_speech_models().await?;
            models
                .into_iter()
                .find(|m| m.id == model)
                .map(|m| m.supported_voices.unwrap_or_default())
                .ok_or_else(|| {
                    anyhow::anyhow!("Model '{model}' not found among OpenRouter TTS models")
                })
        }
        Router::EdenAI => edenai_supported_tts_voices(model).await,
    }
}

/// Returns the ids of all TTS models on the given router.
pub async fn tts_model_ids(router: Router) -> Result<Vec<String>> {
    match router {
        Router::OpenRouter => Ok(openrouter_speech_models()
            .await?
            .into_iter()
            .map(|m| m.id)
            .collect()),
        Router::EdenAI => Ok(edenai_speech_models()
            .await?
            .into_iter()
            .filter_map(|entry| entry.get("id").and_then(|id| id.as_str()).map(String::from))
            .collect()),
    }
}

async fn openrouter_speech_models() -> Result<Vec<ModelEntry>> {
    let client = reqwest::Client::new();
    let resp = client
        .get(OPENROUTER_MODELS_URL)
        .send()
        .await
        .context("Failed to reach the OpenRouter models API")?;
    if !resp.status().is_success() {
        anyhow::bail!("OpenRouter models API returned status {}", resp.status());
    }
    let parsed: ModelsResponse = resp
        .json()
        .await
        .context("Failed to parse the OpenRouter models API response")?;
    Ok(parsed.data)
}

async fn edenai_get(path: &str) -> Result<EdenListResponse> {
    let url = format!("{}{path}", edenai_base_url());
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("Failed to reach the Eden AI models API ({url})"))?;
    if !resp.status().is_success() {
        anyhow::bail!("Eden AI models API returned status {}", resp.status());
    }
    resp.json()
        .await
        .with_context(|| format!("Failed to parse the Eden AI models API response ({url})"))
}

/// Returns Eden AI's TTS catalog as raw JSON entries (public, keyless).
async fn edenai_speech_models() -> Result<Vec<serde_json::Value>> {
    Ok(edenai_get("/audio/speech/models").await?.data)
}

/// Splits an Eden AI model id into its optional provider scope and the bare
/// catalog id: `vertex/gemini-3.8-flash-lite-tts` is
/// `(Some("vertex"), "gemini-3.8-flash-lite-tts")`, a bare catalog id such as
/// `tts-1` is `(None, _)`. Eden AI's TTS catalog ids never contain a `/`, so
/// a `/` can only come from a scope; a lone or leading slash is not one.
fn split_provider_scope(model: &str) -> (Option<&str>, &str) {
    match model.split_once('/') {
        Some((provider, bare)) if !provider.is_empty() && !bare.is_empty() => {
            (Some(provider), bare)
        }
        _ => (None, model),
    }
}

/// Resolves the `provider/model` id the `/audio/voices` query requires from
/// an (optionally provider-scoped) TTS id and its speech-catalog entry.
///
/// A provider scope picks that provider's endpoint and is an error naming
/// the serving providers when the model has none there. A bare id keeps the
/// first serving endpoint, falling back to `pricing_endpoint`.
fn resolve_voice_model_id(
    scope: Option<&str>,
    bare: &str,
    entry: &serde_json::Value,
) -> Result<String> {
    let endpoint_ids: Vec<&str> = entry
        .get("endpoints")
        .and_then(|endpoints| endpoints.as_array())
        .map(|endpoints| {
            endpoints
                .iter()
                .filter_map(|endpoint| endpoint.get("id").and_then(|id| id.as_str()))
                .collect()
        })
        .unwrap_or_default();

    if let Some(provider) = scope {
        let serving: Vec<&str> = endpoint_ids
            .iter()
            .copied()
            .filter(|id| id.split_once('/').map(|(p, _)| p) == Some(provider))
            .collect();
        let exact = format!("{provider}/{bare}");
        if let Some(matched) = serving.iter().copied().find(|id| *id == exact) {
            return Ok(matched.to_string());
        }
        if let Some(matched) = serving.first() {
            return Ok((*matched).to_string());
        }
        let mut providers: Vec<&str> = endpoint_ids
            .iter()
            .filter_map(|id| id.split_once('/').map(|(p, _)| p))
            .collect();
        providers.sort_unstable();
        providers.dedup();
        if providers.is_empty() {
            anyhow::bail!("Model '{bare}' has no serving endpoint on Eden AI");
        }
        anyhow::bail!(
            "Model '{bare}' is not served by '{provider}' on Eden AI; serving providers: {}",
            providers.join(", ")
        );
    }

    endpoint_ids
        .first()
        .map(|id| (*id).to_string())
        .or_else(|| {
            // Fall back to the pricing endpoint, which carries the same
            // `provider/model` form.
            entry
                .get("pricing_endpoint")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| anyhow::anyhow!("Model '{bare}' has no serving endpoint on Eden AI"))
}

/// Returns the voice ids the given Eden AI TTS model publishes.
///
/// The voices endpoint requires the `provider/model` id form, so the bare
/// catalog id (with any provider scope stripped) is resolved through the
/// model's serving endpoints first.
async fn edenai_supported_tts_voices(model: &str) -> Result<Vec<String>> {
    let (scope, bare) = split_provider_scope(model);
    let entry = edenai_speech_models()
        .await?
        .into_iter()
        .find(|m| m.get("id").and_then(|id| id.as_str()) == Some(bare))
        .ok_or_else(|| anyhow::anyhow!("Model '{model}' not found among Eden AI TTS models"))?;

    let qualified = resolve_voice_model_id(scope, bare, &entry)?;

    let voices = edenai_get(&format!("/audio/voices?model={qualified}"))
        .await?
        .data;
    Ok(voices
        .into_iter()
        .filter_map(|voice| voice.get("id").and_then(|id| id.as_str()).map(String::from))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_entry(id: &str, endpoints: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "endpoints": endpoints
                .iter()
                .map(|endpoint| serde_json::json!({"id": endpoint}))
                .collect::<Vec<_>>(),
        })
    }

    #[test]
    fn splits_provider_scope() {
        assert_eq!(
            split_provider_scope("vertex/gemini-3.8-flash-lite-tts"),
            (Some("vertex"), "gemini-3.8-flash-lite-tts")
        );
        assert_eq!(
            split_provider_scope("gemini-3.8-flash-lite-tts"),
            (None, "gemini-3.8-flash-lite-tts")
        );
        assert_eq!(split_provider_scope("tts-1"), (None, "tts-1"));
        assert_eq!(split_provider_scope("vertex/"), (None, "vertex/"));
        assert_eq!(split_provider_scope("/x"), (None, "/x"));
    }

    #[test]
    fn bare_id_resolves_to_first_endpoint() {
        let entry = catalog_entry(
            "gemini-3.8-flash-lite-tts",
            &[
                "google/gemini-3.8-flash-lite-tts",
                "vertex/gemini-3.8-flash-lite-tts",
            ],
        );
        assert_eq!(
            resolve_voice_model_id(None, "gemini-3.8-flash-lite-tts", &entry).unwrap(),
            "google/gemini-3.8-flash-lite-tts"
        );
    }

    #[test]
    fn bare_id_falls_back_to_pricing_endpoint() {
        let entry = serde_json::json!({"id": "chirp", "pricing_endpoint": "google/chirp"});
        assert_eq!(
            resolve_voice_model_id(None, "chirp", &entry).unwrap(),
            "google/chirp"
        );
    }

    #[test]
    fn scope_picks_the_matching_endpoint() {
        let entry = catalog_entry(
            "gemini-3.8-flash-lite-tts",
            &[
                "google/gemini-3.8-flash-lite-tts",
                "vertex/gemini-3.8-flash-lite-tts",
            ],
        );
        assert_eq!(
            resolve_voice_model_id(Some("vertex"), "gemini-3.8-flash-lite-tts", &entry).unwrap(),
            "vertex/gemini-3.8-flash-lite-tts"
        );
        assert_eq!(
            resolve_voice_model_id(Some("google"), "gemini-3.8-flash-lite-tts", &entry).unwrap(),
            "google/gemini-3.8-flash-lite-tts"
        );
    }

    #[test]
    fn unserved_scope_names_the_serving_providers() {
        let entry = catalog_entry(
            "gemini-3.8-flash-lite-tts",
            &["google/gemini-3.8-flash-lite-tts"],
        );
        let err = resolve_voice_model_id(Some("vertex"), "gemini-3.8-flash-lite-tts", &entry)
            .unwrap_err()
            .to_string();
        assert!(err.contains("vertex") && err.contains("google"), "{err}");
    }

    #[test]
    fn no_endpoint_is_an_error() {
        let entry = serde_json::json!({"id": "x"});
        assert!(resolve_voice_model_id(None, "x", &entry).is_err());
        assert!(resolve_voice_model_id(Some("vertex"), "x", &entry).is_err());
    }
}
