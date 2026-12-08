# PolyRig: A Rust Companion for Language Practice, Powered by LLMs

## Overview

PolyRig is a Rust toolkit for language practice and processing. It provides interactive tools — a CLI chat, a Telegram bot with voice conversations, a subtitle translator, and two audio transcribers — mostly powered by LLMs via `rig-core`, routed through [OpenRouter](https://openrouter.ai) or [Eden AI](https://www.edenai.co) per model via a mandatory router prefix (see [Model references](#model-references)).

1.  **CLI (`polyrig`)**: An interactive command-line interface for generic chat and language practice.
2.  **Telegram Bot (`polyrig-bot`)**: A Telegram bot for interacting with the LLM. Supports **voice conversations** for language practice — send audio messages to practice a foreign language, and optionally receive voice replies from the model.
3.  **Subtitle Translator (`translate-subs`)**: A CLI tool to translate `.srt` subtitle files using LLMs.
4.  **Speech to Text (`speech-to-text`)**: A CLI tool to transcribe or translate audio files using OpenAI's Whisper model directly.
5.  **Speech to Text via OpenRouter (`speech-to-text-rig`)**: A CLI tool that transcribes audio through OpenRouter or Eden AI, with verbose timestamps/words, optional speaker diarization, and client-side SRT rendering.

## Configuration

### Setting the API Keys

Model traffic goes through OpenRouter or Eden AI, selected per model reference (see [Model references](#model-references)). The bundled defaults use OpenRouter, so you need its key:

```bash
export OPENROUTER_API_KEY="your_openrouter_api_key_here"
```

To route any model to Eden AI instead, set its key (it falls back to `OPENAI_API_KEY` when unset, and a missing key only errors when an edenai-routed model is actually used):

```bash
export EDENAI_API_KEY="your_edenai_api_key_here"

# Optional: EU data-residency endpoint (default: https://api.edenai.run/v3;
# falls back to OPENAI_BASE_URL when unset)
export EDENAI_BASE_URL="https://api.eu.edenai.run/v3"
```

**Note:** The `speech-to-text` binary uses the OpenAI API directly. To use it, you must set the `OPENAI_API_KEY` environment variable:

```bash
export OPENAI_API_KEY="your_openai_api_key_here"
```

All other binaries, including `speech-to-text-rig`, read `OPENROUTER_API_KEY` for openrouter-routed models and `EDENAI_API_KEY` (or its fallback) for edenai-routed ones.

### Model references

Models are referenced as `<router>/<model-id>`; the router prefix is mandatory:

- `openrouter/<model-id>` → OpenRouter (OpenRouter-style ids keep their `author/slug` form behind the prefix).
- `edenai/<model-id>` → [Eden AI](https://www.edenai.co), whose ids are bare vendor slugs (e.g. `edenai/deepseek-v4-flash-0731`, no `:nitro` suffix).

A bare `<model-id>` (or an unknown prefix) is rejected with an error naming the two valid prefixes.

This syntax works in `talks.toml` (`model`), `defaults.toml` (`transcription_model`, `tts_model`) and `speech-to-text-rig --model`, so each subsystem can use either router independently. `additional_params` are sent to the router's request body as-is: keep OpenRouter-only keys (`provider.*`, `openrouter:*` tools, `reasoning`) out of edenai-routed talks, and use Eden's equivalents (`reasoning_effort`, the `edenai:web_search` tool, `routing`). See `docs/openrouter-to-edenai.md` for details.

Eden AI's environment variables (`EDENAI_API_KEY`, `EDENAI_BASE_URL`) are described in [Setting the API Keys](#setting-the-api-keys).

### Web search (autonomous)

Every talk (CLI and Telegram bot) can search the web autonomously through a client-side `web_search` tool: the model decides when to search. The backend is chosen with `search_backend` in `defaults.toml`:

- **`local`** (default): direct scraping of [DuckDuckGo Lite](https://lite.duckduckgo.com/lite/) (see `src/ddg.rs`) — queries go straight from your machine to DDG, with per-request browser-identity randomization, inter-search pacing, and explicit bot-check detection. No API key and no third-party search service in between; works out of the box.
- **`jina`**: [Jina's search API](https://jina.ai/?sui=apikey) against its **EU endpoint** (`eu-s-beta.jina.ai`) with the `DNT` header (requests are neither cached nor tracked, and Jina does not train on API traffic). Returns richer per-result page excerpts than SERP snippets. Requires `JINA_API_KEY` (or `jina_api_key` in `defaults.toml`). The endpoint can be switched to Jina's global `https://s.jina.ai` with `JINA_SEARCH_BASE_URL`.

### Talk Configuration (`talks.toml` in the config directory)

The behavior of the different "Talks" (conversation modes) is defined in `talks.toml` inside the config directory (`~/.config/polyrig/` on Linux). On first run, the bundled template is copied there automatically. This file specifies:
- **System Prompt**: The instructions given to the model.
- **Model**: The model reference (e.g., `openrouter/deepseek/deepseek-v4-flash:nitro` on OpenRouter, `edenai/gemma-4-26b-a4b-it` on Eden AI).
- **Parameters**: Settings like temperature, history length, and message delimiters.

### Bot Configuration (`defaults.toml` in the config directory)

The Telegram bot reads `defaults.toml` from the config directory (`~/.config/polyrig/` on Linux) for settings like user whitelisting and audio model selection. It is created automatically on first run from the bundled `defaults.toml.template`; an existing local `conf/defaults.toml` is migrated on first run, and user edits are never overwritten. Set `POLYRIG_CONFIG_DIR` to use a non-standard config directory.

```toml
id_whitelist = [
  123456789,  # user_id_1
  987654321,  # user_id_2
]

# Optional: override the transcription model (used for voice messages)
# transcription_model = "openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b"

# Optional: override the TTS model (used for voice replies)
# tts_model = "openrouter/google/gemini-3.8-flash-lite-tts"
# tts_model = "edenai/gemini-3.8-flash-lite-tts"

# Optional: override the TTS voice (varies by model).
# If omitted, a random voice supported by the TTS model is picked for each
# new conversation. List the voices of any model with:
#   polyrig get-tts-voices <model>
# tts_voice = "Charon"

# Optional: TTS response format ("mp3" or "pcm"). "pcm" is encoded to
# Ogg/Opus before being sent to Telegram.
# tts_format = "pcm"

# Optional: maximum output tokens for TTS generation (openrouter-routed
# models only; Eden AI's speech endpoint does not support it).
# max_tts_tokens = 10000

# Search backend for the client-side web_search tool ("local" or "jina";
# see the Web search section below) and its optional Jina API key.
# search_backend = "local"
# jina_api_key = "jina_..."
```

*Note: At least one user ID must be listed; an empty whitelist blocks all access. All audio model fields have sensible defaults.*
## Installation

Assuming you have a Rust toolchain installed, build the project with:

```bash
cargo build --release
```

## Usage

### 1. CLI (`polyrig`)

The CLI allows you to interact with the LLM from your terminal.

**Generic Chat:**
```bash
polyrig generic
```

**Language Practice:**
```bash
polyrig language-practice german advanced
```

*Note: Press Enter twice to send your message. Send an empty message to leave the chat.*

**List TTS voices:**
```bash
# Voices of the model configured in defaults.toml (tts_model)
polyrig get-tts-voices

# Voices of a specific model, on either router
polyrig get-tts-voices openrouter/elevenlabs/eleven-v4-turbo
polyrig get-tts-voices edenai/tts-1
```

After each response, an **interactive scrollable markdown view** of the full conversation is displayed. Use `↑`/`↓`, `PgUp`/`PgDn`, `j`/`k`, or the mouse wheel to scroll. Press `q` or `Esc` to exit. The latest response is re-rendered with markdown formatting after exiting the scroll view.

### 2. Telegram Bot (`polyrig-bot`)

To run the Telegram bot, you need a bot token from BotFather.

```bash
TELOXIDE_TOKEN="your_telegram_bot_token" polyrig-bot
```

#### Voice Conversations for Language Practice

The bot supports **full voice conversations** — ideal for practicing a foreign language:

- **Send voice messages** (audio) to the bot — they are automatically transcribed using the configured transcription model (default: `openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b`) and sent to the LLM.
- **Receive voice replies** — when enabled, the bot generates spoken responses using text-to-speech, so you can listen instead of reading.
- Choose any language and proficiency level (e.g., German Advanced) for targeted practice with grammar correction.

To enable voice replies, select the language practice talk in the bot and confirm when prompted "Enable voice replies?".

If `tts_voice` is not set in `defaults.toml`, a random voice supported by the TTS model is chosen for each new conversation and kept for its duration.

### 3. Subtitle Translator (`translate-subs`)

Translate `.srt` files from one language to another.

```bash
translate-subs input.srt output.srt english
```

**Debug Mode:**
To enable debug logging (shows the first 20 lines of requests and responses from OpenRouter), set the `RUST_LOG` environment variable to `debug`:

```bash
RUST_LOG=debug translate-subs input.srt output.srt english
```

For more options (like chunk size), run:
```bash
translate-subs --help
```

### 4. Speech to Text (`speech-to-text`)

Transcribe or translate audio files using OpenAI's Whisper models.

**Transcription:**
```bash
speech-to-text input.mp3 output.txt
```

**Translation (to English):**
```bash
speech-to-text input.mp3 output.txt --to-eng
```

**SRT Output:**
```bash
speech-to-text input.mp3 output.srt --srt
```

For more options, run:
```bash
speech-to-text --help
```

### 5. Speech to Text via OpenRouter (`speech-to-text-rig`)

Transcribe audio through OpenRouter (or Eden AI) using `OPENROUTER_API_KEY` (plus `EDENAI_API_KEY` for edenai-routed models). The default output is verbose JSON containing the text plus segment and word timings.

**Transcription:**
```bash
speech-to-text-rig input.mp3 output.json
```

**SRT Output:**
```bash
speech-to-text-rig input.mp3 output.srt --srt
```

**Speaker Diarization:**
```bash
speech-to-text-rig input.mp3 output.json --diarize
```

Use `--model` to choose another speech-to-text model via a model reference (e.g. `edenai/whisper-large-v3-turbo`), `--language` for the audio's ISO-639-1 code, and `--prompt` to guide transcription style (a top-level request field on Eden AI, a provider-native option on OpenRouter). `--diarize` defaults to `openrouter/microsoft/mai-transcribe-2` with Azure diarization on OpenRouter and sends `diarize: true` on Eden AI.

For more options, run:
```bash
speech-to-text-rig --help
```

`speech-to-text` remains the path for OpenAI-direct transcription and server-side SRT; `speech-to-text-rig` does not support translation to English.

## Architecture

For a detailed overview of the project structure, see [docs/architecture.md](docs/architecture.md).

## Author

Francesco Versaci <francesco.versaci@gmail.com>

## License

Licensed under the GNU Affero General Public License v3.0.
