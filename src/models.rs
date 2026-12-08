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
/// mandatory).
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

/// Returns the voice ids the given Eden AI TTS model publishes.
///
/// The voices endpoint requires the `provider/model` id form, so the bare
/// catalog id is resolved through the model's serving endpoints first.
async fn edenai_supported_tts_voices(model: &str) -> Result<Vec<String>> {
    let entry = edenai_speech_models()
        .await?
        .into_iter()
        .find(|m| m.get("id").and_then(|id| id.as_str()) == Some(model))
        .ok_or_else(|| anyhow::anyhow!("Model '{model}' not found among Eden AI TTS models"))?;

    let qualified = entry
        .get("endpoints")
        .and_then(|endpoints| endpoints.as_array())
        .and_then(|endpoints| endpoints.first())
        .and_then(|endpoint| endpoint.get("id"))
        .and_then(|id| id.as_str())
        .map(str::to_string)
        .or_else(|| {
            // Fall back to the pricing endpoint, which carries the same
            // `provider/model` form.
            entry
                .get("pricing_endpoint")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| anyhow::anyhow!("Model '{model}' has no serving endpoint on Eden AI"))?;

    let voices = edenai_get(&format!("/audio/voices?model={qualified}"))
        .await?
        .data;
    Ok(voices
        .into_iter()
        .filter_map(|voice| voice.get("id").and_then(|id| id.as_str()).map(String::from))
        .collect())
}
