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

use anyhow::{Context, Result, bail};
use clap::Parser;
use polyrig::routers::Router;
use rig_core::transcription::{TranscriptSegment, TranscriptionRequestBuilder};
use serde_json::{Value, json};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

const DEFAULT_MODEL: &str = "openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b";
const DIARIZATION_MODEL: &str = "openrouter/microsoft/mai-transcribe-2";
const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Input audio file
    audio_fn: PathBuf,
    /// Output text file (JSON by default, SubRip with --srt)
    out_txt: PathBuf,
    /// Transcription model reference: `openrouter/<model-slug>` or
    /// `edenai/<model-id>` (the router prefix is mandatory)
    #[arg(long)]
    model: Option<String>,
    /// Produce SubRip SRT output from verbose segments
    #[arg(long, default_value_t = false)]
    srt: bool,
    /// Enable speaker diarization (uses the Azure-backed diarization model
    /// by default on OpenRouter; Eden AI models take a `diarize` flag)
    #[arg(long, default_value_t = false)]
    diarize: bool,
    /// ISO-639-1 language code of the audio
    #[arg(long)]
    language: Option<String>,
    /// Prompt to guide transcription style (a provider-native option on
    /// OpenRouter, a top-level request field on Eden AI)
    #[arg(long)]
    prompt: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    let model_ref = args.model.clone().unwrap_or_else(|| {
        if args.diarize {
            DIARIZATION_MODEL.to_string()
        } else {
            DEFAULT_MODEL.to_string()
        }
    });
    let (router, model) = Router::split_model_ref(&model_ref)?;

    let mut params = json!({
        "response_format": "verbose_json",
        "timestamp_granularities": ["segment", "word"],
    });

    let mut provider_options = serde_json::Map::new();
    if args.diarize {
        match router {
            Router::OpenRouter => {
                provider_options.insert(
                    "azure".to_string(),
                    json!({"diarization": {"enabled": true}}),
                );
            }
            Router::EdenAI => {
                params["diarize"] = json!(true);
            }
        }
    }
    if let Some(prompt) = &args.prompt {
        match router {
            Router::OpenRouter => match provider_tag(model).await {
                Some(tag) => {
                    let entry = provider_options
                        .entry(tag)
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if let Some(options) = entry.as_object_mut() {
                        options.insert("prompt".to_string(), json!(prompt));
                    }
                }
                None => eprintln!(
                    "warning: could not determine the serving provider for {model}; ignoring --prompt"
                ),
            },
            Router::EdenAI => {
                params["prompt"] = json!(prompt);
            }
        }
    }
    if !provider_options.is_empty() {
        params["provider"] = json!({"options": provider_options});
    }

    let client = router
        .client()
        .with_context(|| format!("failed to create the {router} client"))?;
    let transcription = client.transcription(model);

    let mut request = TranscriptionRequestBuilder::from_file(&args.audio_fn)
        .with_context(|| format!("failed to read {}", args.audio_fn.display()))?
        .additional_params(params);
    if let Some(language) = &args.language {
        request = request.language(language.clone());
    }

    println!("Transcribing with {model_ref} ({router})...");
    let response = transcription
        .call(request.build())
        .await
        .context("transcription request failed")?;

    let mut out_file = File::create(&args.out_txt)
        .with_context(|| format!("failed to create {}", args.out_txt.display()))?;

    if args.srt {
        if response.segments.is_empty() {
            bail!("the response contains no segments; cannot render SRT output");
        }
        println!("Producing SRT transcription output...");
        out_file.write_all(render_srt(&response.segments).as_bytes())?;
    } else {
        println!("Producing verbose JSON transcription output...");
        let json_output = serde_json::to_string_pretty(&response)?;
        writeln!(out_file, "{json_output}")?;
    }

    Ok(())
}

/// Looks up the serving provider tag for `model` through OpenRouter's
/// endpoints API. Returns `None` when it cannot be determined.
async fn provider_tag(model: &str) -> Option<String> {
    let (author, slug) = model.split_once('/')?;
    let url = format!("{OPENROUTER_API_BASE}/models/{author}/{slug}/endpoints");
    let response = reqwest::Client::new().get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let document: Value = response.json().await.ok()?;
    document
        .get("data")?
        .get("endpoints")?
        .as_array()?
        .first()?
        .get("tag")?
        .as_str()
        .map(str::to_string)
}

/// Renders SubRip cues from verbose transcript segments. Cue numbers are the
/// 1-based segment index; speaker labels, when present, are prefixed on the cue
/// text.
fn render_srt(segments: &[TranscriptSegment]) -> String {
    let mut output = String::new();
    for (index, segment) in segments.iter().enumerate() {
        let text = segment.text.trim();
        let cue_text = match segment.speaker.as_deref().map(str::trim) {
            Some(speaker) if !speaker.is_empty() => format!("- Speaker {speaker}: {text}"),
            _ => text.to_string(),
        };
        output.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            format_timestamp(segment.start),
            format_timestamp(segment.end),
            cue_text,
        ));
    }
    output
}

/// Formats seconds as an SRT timestamp (`HH:MM:SS,mmm`).
fn format_timestamp(seconds: f64) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let milliseconds = total_ms % 1000;
    let total_seconds = total_ms / 1000;
    let seconds = total_seconds % 60;
    let minutes = (total_seconds / 60) % 60;
    let hours = total_seconds / 3600;
    format!("{hours:02}:{minutes:02}:{seconds:02},{milliseconds:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(start: f64, end: f64, text: &str, speaker: Option<&str>) -> TranscriptSegment {
        TranscriptSegment {
            start,
            end,
            text: text.to_string(),
            speaker: speaker.map(str::to_string),
        }
    }

    #[test]
    fn formats_timestamps() {
        assert_eq!(format_timestamp(0.0), "00:00:00,000");
        assert_eq!(format_timestamp(1.234), "00:00:01,234");
        assert_eq!(format_timestamp(61.5), "00:01:01,500");
        assert_eq!(format_timestamp(3661.007), "01:01:01,007");
        assert_eq!(format_timestamp(-1.0), "00:00:00,000");
    }

    #[test]
    fn renders_cues_with_numbers_and_timing() {
        let srt = render_srt(&[
            segment(0.0, 1.25, "Hello there.", None),
            segment(1.25, 2.5, "General Kenobi.", None),
        ]);
        assert_eq!(
            srt,
            "1\n00:00:00,000 --> 00:00:01,250\nHello there.\n\n\
             2\n00:00:01,250 --> 00:00:02,500\nGeneral Kenobi.\n\n"
        );
    }

    #[test]
    fn prefixes_speaker_labels() {
        let srt = render_srt(&[segment(0.0, 1.0, "Hi.", Some("0"))]);
        assert!(srt.contains("- Speaker 0: Hi."));
    }

    #[test]
    fn renders_empty_segments_as_empty_output() {
        assert!(render_srt(&[]).is_empty());
    }
}
