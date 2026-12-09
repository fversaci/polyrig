# AGENTS.md - Guidelines for Working in This Repository

## Project Overview

PolyRig is a Rust project providing LLM-powered conversational interfaces via `rig-core`. Model traffic is routed through configurable routers: OpenRouter or Eden AI, selected by a mandatory router prefix on each model reference (see "Model references" below). It consists of a core library and five binaries:

1. **CLI (`polyrig`)**: Interactive command-line interface for generic chat and language practice. Also provides `polyrig get-tts-voices [MODEL_REF]` to list the TTS voices supported by a TTS model on either router (default: the `tts_model` from `defaults.toml`).
2. **Telegram Bot (`polyrig-bot`)**: Telegram bot for LLM interaction.
3. **Subtitle Translator (`translate-subs`)**: CLI tool to translate `.srt` subtitle files.
4. **Speech to Text (`speech-to-text`)**: CLI tool to transcribe/translate audio using OpenAI's Whisper.
5. **Speech to Text via OpenRouter (`speech-to-text-rig`)**: CLI tool to transcribe audio through OpenRouter (or Eden AI with `--model edenai/...`) with verbose segments/words, optional speaker diarization, and client-side SRT rendering.

### Model references

A *model reference* is `<router>/<model-id>` and the router prefix is mandatory: `openrouter/...` selects OpenRouter and `edenai/...` selects Eden AI; bare ids and unknown prefixes are rejected with an error. This syntax is accepted in `talks.toml` (`model`), `defaults.toml` (`transcription_model`, `tts_model`), and `speech-to-text-rig --model`. Eden AI model ids are bare vendor slugs (no `:nitro` suffix, no `provider/` scope), except on the TTS side, where an optional provider scope (`edenai/vertex/gemini-3.8-flash-lite-tts`) pins the serving provider for `/v3/audio/speech` and is resolved through the catalog's `endpoints[].id` for voice discovery. `additional_params` are passed to the router's request body as-is, so OpenRouter-only keys (`provider.*`, `openrouter:*` tools, `reasoning`) and Eden AI keys (`reasoning_effort`, `edenai:web_search` tool, `routing`) must be kept per-router; the bot's `max_output_tokens` TTS parameter is only attached for openrouter-routed TTS models. See `docs/openrouter-to-edenai.md`.

## Essential Commands

### Build & Run

```bash
# Build all binaries in release mode
cargo build --release

# Run specific binary
cargo run --bin polyrig -- [subcommand]
cargo run --bin polyrig-bot
cargo run --bin translate-subs -- [args]
cargo run --bin speech-to-text -- [args]
cargo run --bin speech-to-text-rig -- [args]

# Run bot with token (from run-bot.sh)
TELOXIDE_TOKEN="..." RUST_LOG=info cargo run --bin polyrig-bot
```

### Testing & Linting

```bash
# No tests currently exist in the project

# Check code without building
cargo check

# Format code
cargo fmt

# Lint
cargo clippy
```

### Common CLI Usage

```bash
# Generic chat
polyrig generic

# Language practice (e.g., German B2)
polyrig language-practice german b2

# Note: Press Enter twice to send message in CLI
```

## Environment Variables

- **`OPENROUTER_API_KEY`**: Required whenever an OpenRouter-routed model is used (all binaries except `speech-to-text`).
- **`OPENAI_API_KEY`**: Required only for `speech-to-text` (uses OpenAI Whisper directly). Also serves as the fallback API key for the edenai router.
- **`EDENAI_API_KEY`**: Optional; only needed when an `edenai/`-prefixed model reference is used. Falls back to `OPENAI_API_KEY` when unset.
- **`EDENAI_BASE_URL`**: Optional override of Eden AI's base URL (default `https://api.edenai.run/v3`; use `https://api.eu.edenai.run/v3` for EU data residency). Falls back to `OPENAI_BASE_URL` when unset.
- **`JINA_API_KEY`**: Optional; key for the Jina-backed `web_search` backend (falls back to `jina_api_key` in `defaults.toml`; env wins). Only used when `search_backend = "jina"`; the default `local` backend needs no key. Get a key for free: https://jina.ai/?sui=apikey.
- **`JINA_SEARCH_BASE_URL`**: Optional override of the Jina search endpoint. Defaults to the EU beta host `https://eu-s-beta.jina.ai` (all infrastructure and data processing within EU jurisdiction; requests carry `DNT: 1`, so Jina neither caches nor tracks them). The global endpoint is `https://s.jina.ai`.
- **`TELOXIDE_TOKEN`**: Required for the Telegram bot (from BotFather).
- **`POLYRIG_CONFIG_DIR`**: Overrides the config directory (default: `~/.config/polyrig/` on Linux).
- **`RUST_LOG`**: Controls logging level (e.g., `info`, `debug`).

## Configuration Files

Configuration lives in the standard config directory (`~/.config/polyrig/` on Linux, resolved via the `dirs` crate, overridable with `POLYRIG_CONFIG_DIR`). On first start, the binaries create the directory and copy the bundled templates (`conf/talks.toml` and `conf/defaults.toml.template`, embedded with `include_str!`) — see `ensure_config()` in `src/config.rs`. Existing files are never overwritten, and a legacy `conf/defaults.toml` found in the working directory is migrated on first run so existing whitelist settings survive.

### `talks.toml` (in the config directory)

Defines system prompts, models, and parameters for each conversation mode ("Talk"). Key fields:

- `system_prompt`: Instructions for the model (supports `{lang}` and `{level}` interpolation for language practice)
- `model`: Model reference `<router>/<model-id>` with a mandatory prefix (e.g., `openrouter/deepseek/deepseek-v4-flash:nitro`, `edenai/gemma-4-26b-a4b-it`)
- `prefix`/`suffix`: Delimiters added to user messages (used for language practice to wrap text in `<correct_me>` tags)
- `max_hist`: Maximum conversation history length (0 = no history)
- `first_msg`: Optional initial message shown to the user on startup
- `generate_response`: If `true`, generates an initial response on startup by sending a trigger message to the model
- `temperature`: Model temperature (optional)
- `additional_params`: Extra parameters passed to the router's request body as-is (e.g., `response_format` for JSON schema enforcement; OpenRouter-only keys like `provider.require_parameters` must be dropped for edenai-routed models)

### `defaults.toml` (in the config directory)

Bot-specific settings:

- `id_whitelist`: List of allowed Telegram user IDs. An empty list blocks all access; at least one ID must be present. Created automatically on first run from the bundled `defaults.toml.template`.
- `transcription_model`: Model reference for voice message transcription (default: `openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b`).
- `tts_model`: Model reference for voice reply generation (default: `openrouter/google/gemini-3.8-flash-lite-tts`, which outputs raw PCM).
- `tts_format`: TTS response format, "mp3" or "pcm" (default: "pcm"). PCM output is encoded to Ogg/Opus before being sent to Telegram.
- `tts_voice`: Optional voice name for TTS output. When omitted, a random voice supported by the TTS model is picked for each new conversation (via the model's router voice API; falls back to `Charon` on failure). Available voices for a model can be listed with `polyrig get-tts-voices [MODEL_REF]`.
- `jina_api_key`: Optional Jina search API key, used when `search_backend = "jina"` (the `JINA_API_KEY` environment variable takes precedence).
- `search_backend`: Backend for the client-side `web_search` tool on every talk: `"local"` (the default; direct DuckDuckGo Lite scraping via the `ddg` module, no API key) or `"jina"` (Jina's EU search endpoint, richer per-result excerpts, needs `jina_api_key`/`JINA_API_KEY`).

## Architecture & Data Flow

### Core Library (`src/lib.rs`, `src/talks.rs`, `src/config.rs`)

- **`config` module**: Resolves the config directory (`~/.config/polyrig/` via the `dirs` crate, overridable with `POLYRIG_CONFIG_DIR`), embeds the bundled templates with `include_str!`, and installs them on first run via `ensure_config()` (never overwriting existing files, migrating a legacy `conf/defaults.toml`).
- **`models` module** (`src/models.rs`): TTS voice discovery per router: OpenRouter keeps the public models API (`GET /api/v1/models?output_modalities=speech`, `supported_voices` field); Eden AI uses the public `GET /v3/audio/speech/models` catalog and `GET /v3/audio/voices?model=<provider>/<id>` (the bare catalog id is resolved to the `provider/model` form through the model's `endpoints[].id`). Entry points: `supported_tts_voices(model_ref)` and `tts_model_ids(router)`. An Eden AI TTS id with a provider scope (`edenai/<provider>/<model-id>`) is stripped to the bare catalog id for the lookup and resolved to that provider's endpoint; an unserved scope is an error naming the serving providers.
- **`web_search` module** (`src/web_search.rs`): client-side tool the model can call autonomously on every talk (CLI and bot). Two backends behind one tool interface, selected by `search_backend` in `defaults.toml`: `local` (default) scrapes DuckDuckGo Lite directly through the `ddg` module; `jina` calls Jina's search API in its documented POST JSON form (`{"q": ...}`, `Accept: application/json`) against the EU beta endpoint with `DNT: 1` (no caching/tracking; Jina does not train on API traffic). Results from either backend are rendered as a compact source-attributed block (per-result excerpt caps, overall context cap), and the agent gets extra turns for the search exchange. An unknown `search_backend` value, a missing Jina key, or a local-backend build failure disables the tool with a warning. Searches within one exchange share a hard 30 s wall-clock cap (reset after 2 min idle): each search is bounded by the remaining budget, so cumulative search time never exceeds it, and cut-off or refused calls return an "answer now" instruction instead of searching again; the turn cap stays the loop guard. The Jina endpoint can be overridden with `JINA_SEARCH_BASE_URL`.
- **`ddg` module** (`src/ddg.rs`): DuckDuckGo Lite search client for the `local` backend, porting the anti-blocking techniques proven in the Crush CLI: `lite.duckduckgo.com/lite/` endpoint, per-request randomized `User-Agent`/`Accept-Language` (pools of 11/5), browser-navigation headers (`Sec-Fetch-*` etc.), a random 0.5-2 s gap between consecutive searches (process-wide), and explicit detection of DDG's bot-check interstitials (HTTP 202 or anomaly-page markers) surfaced as `DdgError::RateLimited` instead of a silent zero-result parse; redirect links (`//duckduckgo.com/l/?uddg=`) are decoded to destinations. Parsing uses `scraper` (CSS selectors over `a.result-link` / `td.result-snippet`); has fixture-based unit tests plus a network probe test (ignored by default).
- **`routers` module** (`src/routers.rs`): Dual-router support. `Router::split_model_ref(model_ref)` splits `<router>/<model-id>` into a `Router` and the bare model id (the prefix is mandatory; bare ids and unknown prefixes are rejected with an error naming the two valid routers); `Router::client()` builds the rig `OpenAI` client per router (OpenRouter via `openrouter::from_env()`; Eden AI via the stock OpenAI provider pointed at `EDENAI_BASE_URL`/`OPENAI_BASE_URL`/`https://api.edenai.run/v3` with `EDENAI_API_KEY`/`OPENAI_API_KEY`). Has unit tests for the parser.
- **`bot_config` module** (`src/bot_config.rs`): Shared `BotConfig` struct for `defaults.toml` (used by both `polyrig` and `polyrig-bot`), with optional `tts_voice` and the `DEFAULT_TTS_VOICE` fallback constant.
- **`Talk` enum**: Defines conversation modes (`Generic`, `LanguagePractice`, `TranslateSubs`). Derives `clap::Subcommand` for CLI argument parsing.
- **`Conversation` struct**: Manages agent, message history, and streaming. Key methods:
  - `stream_response()`: Sends user message, returns streaming result, adds user message to history, trims history.
  - `add_assistant_response()`: Appends assistant response to history after streaming completes.
  - `trim_history()`: Enforces `max_hist` limit and ensures history starts with a `User` message.
- **`stream_messages()`**: Converts a `rig-agent` streaming response into `Stream<Item = Result<String>>`, filtering out reasoning content.

### CLI Binary (`src/bin/polyrig/`)

- Uses `clap` to parse the top-level subcommand (`Command::Talk(Talk)` or `Command::GetTtsVoices { model }`).
- Uses `rustyline` for interactive input.
- Reads multi-line messages until empty line (user presses Enter twice).
- Streams responses raw (no formatting) for smooth live display.
- After streaming completes, shows an **interactive scrollable markdown view** of the full conversation (via `view_markdown.rs` using `termimad`), supporting PgUp/PgDn, arrow keys, and mouse wheel.
- After exiting scroll view, re-renders the latest response with markdown formatting (using `termimad::MadSkin`).

### Telegram Bot (`src/bin/polyrig-bot/`)

- **State machine** (in `telegram.rs`):
  - `Bouncer`: Checks user whitelist.
  - `Start`: Shows main menu.
  - `InitTalk`: User selects talk type via inline keyboard.
  - `ChooseLevel`/`SetLevel`: For language practice, select proficiency level.
  - `DoTalk`: Active conversation, streams responses with live updates.
- Uses `teloxide`'s dialogue system with in-memory storage.
- Streams responses character-by-character to Telegram with editing.

### Subtitle Translator (`src/bin/translate-subs.rs`)

- Parses SRT files using `subtp` crate.
- Chunks subtitles (default 256 blocks), attempting to split at sentence boundaries.
- Converts each chunk to JSON with random 5-char labels, sends to LLM, parses translated JSON back.
- Retries up to 3 times on errors, creating a fresh translator agent each retry.
- Handles text spreading across multiple subtitle frames when merging occurs.

### Speech to Text (`src/bin/speech-to-text.rs`)

- Uses `async-openai` directly (not OpenRouter).
- Supports transcription (`--to-eng` flag for translation to English).
- Output formats: JSON (default, with diarization) or SRT (`--srt` flag).
- Optional prompt to guide style.

### Speech to Text via OpenRouter (`src/bin/speech-to-text-rig.rs`)

- Uses `rig-core`'s transcription driver; `--model` accepts a model reference (`openrouter/<slug>` or `edenai/<id>`; the prefix is mandatory).
- Requests `verbose_json` with segment and word granularities; writes the normalized response as pretty JSON by default.
- `--srt` renders SubRip locally from segments (cue numbers are 1-based indices; speaker labels are prefixed when present).
- `--diarize` defaults to `openrouter/microsoft/mai-transcribe-2` with the Azure diarization provider option on OpenRouter; on Eden AI it sends a top-level `diarize: true` field instead.
- `--prompt` is a top-level request field on Eden AI; on OpenRouter it is sent as a provider-native option under the serving provider tag discovered through OpenRouter's endpoints API (warned and ignored when the tag cannot be determined).
- Default model: `openrouter/nvidia/nemotron-3.5-asr-streaming-multilingual-0.6b`; `--to-eng` is not supported.

## Code Patterns & Conventions

### Error Handling

- Uses `anyhow::Result` throughout for simple error propagation.
- Errors are typically logged or printed, not extensively handled.

### Async Patterns

- All binaries use `#[tokio::main]`.
- Streaming uses `tokio_stream::StreamExt`.
- `std::pin::pin!` used to pin streams before polling.

### History Management

- Conversation history is a `Vec<Message>` (from `rig-core`).
- Streaming runs use `rig-agent` (`agent.prompt(..).history(..).stream()`).
- History is trimmed **after** each exchange to maintain a bounded context window.
- `max_hist = 0` means no history is kept (each exchange is independent).

### Message Delimiters (Prefix/Suffix)

- The `presuff` tuple `(prefix, suffix)` is applied to user messages before sending to the model.
- Used primarily for language practice to wrap user text in `<correct_me>...</correct_me>` tags.
- The delimiters are configured per talk type in `talks.toml` (config directory).

## Important Gotchas

### 1. Edition 2024

The `Cargo.toml` specifies `edition = "2024"`. This is a future Rust edition (not yet stable as of 2025). You may need a nightly toolchain or may encounter compilation issues on stable.

### 2. Deprecated ParseMode::Markdown

`src/bin/polyrig-bot/telegram.rs` uses `ParseMode::Markdown` (deprecated in favor of `MarkdownV2`). This is acceptable — `MarkdownV2` requires escaping special characters which is error-prone for LLM output, so the legacy mode is kept intentionally.

### 3. Config File Paths

Config files live in the standard config directory (`~/.config/polyrig/` on Linux, overridable with `POLYRIG_CONFIG_DIR`), resolved by `src/config.rs`. On first run the templates are copied there; the old relative `conf/` paths are only used as the embedded template source and for legacy migration. The working directory no longer needs to be the project root.

### 4. First-Run Migration

`ensure_config()` migrates a legacy local `conf/defaults.toml` into the config directory when `defaults.toml` does not exist there yet. `conf/talks.toml` is not migrated: the compiled-in template is identical to the repo file. Templates are only-copied-if-missing; user edits to config-dir files are never overwritten.

### 5. Message Delimiters and Empty Input

In the CLI, the `read_msg` function reads until an empty line. If the user just presses Enter (empty message), it returns `None` and the loop exits. This is intentional behavior.

### 6. History Asymmetry

`stream_response()` adds the user message to history **before** streaming the response, but the response is only added via a separate `add_assistant_response()` call after streaming completes. If streaming fails mid-response, the user message is in history but the (partial) assistant response is not, which could cause asymmetry.

### 7. Subtitle Random Labels

The subtitle translator generates random 5-character alphanumeric labels for each subtitle block. These are used as JSON keys to prevent the LLM from reordering content. The labels must be preserved exactly in the translated output.

### 8. Speech-to-Text Model

The transcription uses `gpt-4o-transcribe-diarize` model (not standard Whisper) when outputting JSON with diarization. The translation uses `whisper-1`.

### 9. No Test Suite

The subsystem-specific unit tests live beside the code; `speech-to-text-rig` has tests for SRT timestamp/cue rendering, and `src/routers.rs` / `src/web_search.rs` have tests for the model-reference parser and the search tool. Run them with `cargo test` (or `cargo test --bin speech-to-text-rig`). All other validation is manual or through runtime usage.

## File Structure

```
src/
├── config.rs                       # Config dir resolution, embedded templates, first-run setup
├── models.rs                       # TTS voice discovery per router (OpenRouter + Eden AI catalogs)
├── routers.rs                      # Dual-router model references and per-router rig clients
├── ddg.rs                          # DuckDuckGo Lite search client (local web_search backend)
├── web_search.rs                   # Client-side web_search tool (DDG Lite or Jina)
├── bot_config.rs                   # Shared BotConfig (defaults.toml) and TTS voice fallback
├── lib.rs                          # Library root (exports bot_config, config, models, routers, talks, web_search)
├── talks.rs                        # Core: Talk enum, Conversation struct, streaming
└── talks/
    └── lang_practice.rs            # Lang and LangLevel enums
src/bin/
├── speech-to-text.rs               # Speech-to-text binary (OpenAI direct)
├── speech-to-text-rig.rs           # Speech-to-text binary (OpenRouter/Eden AI via rig)
├── translate-subs.rs               # Subtitle translator binary
└── polyrig/
    ├── main.rs                     # CLI binary entry point
    └── view_markdown.rs            # Interactive scrollable markdown viewer
└── polyrig-bot/
    ├── main.rs                     # Bot entry point, config loading
    ├── opus_ogg.rs                 # PCM to Ogg/Opus encoder for voice replies
    └── telegram.rs                 # Bot state machine and handlers
conf/
├── talks.toml                      # Bundled talks template (embedded; copied on first run)
└── defaults.toml.template          # Bundled bot config template (embedded; defaults.toml is user-side)
docs/
├── architecture.md                 # High-level architecture overview
└── srt-translation.md              # Details on subtitle translation
```

## Dependencies

Key crates:

- **`rig-core`**: LLM abstraction layer. Chat, transcription, and TTS/audio generation run through its OpenAI-shaped clients: the OpenRouter provider and the stock OpenAI provider repointed at Eden AI, selected per model reference. Requires the `audio`, `image`, and `reqwest` features.
- **`rig-agent`**: Agent runtime (`Agent`, `AgentBuilder`, streaming) used by the library and binaries.
- **`async-openai`**: Direct OpenAI API client (for speech-to-text binary).
- **`teloxide`**: Telegram bot framework.
- **`opus`**: Opus encoder (libopus bindings) used to re-encode PCM TTS output.
- **`ogg`**: Ogg container muxing for Opus voice replies.
- **`clap`**: CLI argument parsing (with derive macros).
- **`scraper`**: HTML parsing (html5ever CSS selectors) for the DDG Lite search client.
- **`rustyline`**: Readline-like input for CLI.
- **`tokio`**: Async runtime (full features).
- **`serde`/`serde_json`**: Serialization.
- **`toml`**: Config file parsing.
- **`strum`/`strum_macros`**: Enum utilities (derive Display, EnumString, EnumIter).
- **`subtp`**: SRT subtitle parsing.
- **`chrono`**: Date/time handling.
- **`anyhow`**: Error handling.
- **`log`/`pretty_env_logger`/`env_logger`**: Logging.
- **`termimad`**: Markdown rendering and interactive scrollable views (CLI).
- **`async-stream`**: Async stream macros.
- **`rand`**: Random label generation for subtitle translation; random TTS voice selection per conversation.
- **`reqwest`**: HTTP client for the OpenRouter models API and the Eden AI public catalogs (TTS voice discovery).
