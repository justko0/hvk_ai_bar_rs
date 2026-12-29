# HVK AI Bar — Rust Edition

[Українська документація](README.uk.md) · [Windows builds](https://github.com/justko0/hvk_ai_bar_rs/actions)

A native Windows x64 companion for **Hot Virtual Keyboard** that combines adaptive Ukrainian/English word prediction, spelling correction, contextual phrase completion, and voice-to-text. This Rust edition replaces the earlier Python prototype with native Win32 windows, Windows audio capture, a local SQLite language memory, and optional cloud AI. Hot Virtual Keyboard itself is a separate application and must be installed.

## Features

- **Local-first prediction:** suggestions from two letters by default, ranked by frequency, personal usage, recent context, typing corrections, and keyboard-layout errors. The highest-ranked suggestion occupies the center of the bar; choose three or five suggestions.
- **Personal language memory:** learn individual words and recurring expressions, use up to five previous words for next-word prediction, and suggest multi-word continuations when confidence is high. Local statistical prediction is not a full grammar or language model.
- **Spelling assistance:** insertion, deletion, substitution, adjacent transposition, keyboard-neighbor weighting, Ukrainian endings, and explicit correction feedback. New words may be added by confirming the original spelling.
- **Native compact settings:** dark accent-aware side panel, automatic placement around the keyboard, DPI-aware scaling, appearance, dictionaries, voice/API, privacy, system, microphone, statistics, and optional AI.
- **Voice dictation:** Windows WASAPI input via CPAL; 16 kHz mono PCM; microphone selection, gain and noise gate, 1/5/10-minute recording limits, live duration and peak level. Enter stops recording; recognized text is inserted into the original field. Optional automatic Enter after insertion is disabled by default.
- **One-click offline speech:** automatic download, extraction, SHA-256 verification and activation of the selected Whisper model. No API key is required for offline speech after installation.
- **Optional cloud AI:** Gemini, Groq, Cloudflare Workers AI for speech; Gemini and OpenRouter for low-confidence text prediction. Provider keys remain independent of offline mode.
- **Portable learning:** separate personal/work profiles, local dialogue import, export/import of learned words, phrases and ranking preferences, automatic SQLite backups.
- **Metrics:** prediction selection and ranking, corrections, next-word usage, estimated saved characters and latency percentiles; aggregate voice statistics for 1/7/30 days. Audio is not archived by the application.

## Installation and first run

1. Install and open Hot Virtual Keyboard on Windows x64.
2. Open a successful [GitHub Actions build](https://github.com/justko0/hvk_ai_bar_rs/actions), download `hvk_ai_bar-windows-x64`, and extract its ZIP into a writable folder.
3. Run `hvk_ai_bar.exe`. The first run automatically downloads and prepares Ukrainian and English dictionaries, creates `HVK_Data`, a configuration file, and the SQLite memory. Internet is required for the initial dictionary setup.
4. Open the on-screen keyboard to display the suggestion bar. Open the gear icon for settings. Begin typing and select a suggestion to insert it into the focused application.

After dictionary initialization, ordinary text suggestions work without an Internet connection. Speech is also offline when a Whisper model is installed and offline recognition is enabled. Cloud assistance is optional.

## Offline voice setup

Open **Settings → Microphone**, select a model, then click **Install and enable**. The installer fetches the pinned official Windows CPU release of whisper.cpp and the model, verifies the SHA-256 checksums, automatically extracts the executable and its dependencies, and saves the model selection and `offline = 1`. No manual extraction, API credentials, or separate Whisper setup is needed. The first installation requires Internet access. Download cancellation, progress and partial-model resume are supported.

| Model | Approx. download | When to choose |
| --- | ---: | --- |
| Tiny (quantized) | 31 MB | Lower-power CPU, quickest start |
| Base (quantized) | 60 MB | Balanced default |
| Small | 488 MB | Better recognition at higher CPU/memory cost |
| Medium (quantized) | 539 MB | Higher-quality candidate for more powerful CPUs |

Use **CPU threads** to tune processing. These models run on the CPU; GPU acceleration is not part of this release. Accuracy and latency depend on language, hardware, microphone and background noise. The existing `ggml-base.bin` installation is supported.

### Dictation workflow

1. Focus the destination text field and press the microphone button.
2. Dictate. Press Enter or the microphone button again to stop; Escape cancels the recording.
3. The application transcribes audio and inserts text into the original field. A focus or page change aborts insertion. An optional setting sends an additional Enter after confirmed insertion; leave it off if you want to edit before sending.

Audio is temporarily written as a continuously updated WAV while capturing and transcribing. Recordings longer than five minutes are processed in chunks without changing the original audio. Normal completion, cancellation and errors trigger temporary-file cleanup; abrupt termination or Windows file locking can leave temporary files that may require system cleanup. Aggregate statistics contain durations, counts and processing time, not audio or transcript history.

## Cloud API configuration

Keys are stored through Windows Credential Manager, not hardcoded in source. Create your own keys and use the direct links in Settings. Provider accounts may have variable quotas and charges; the program's usage counters are local protective estimates, not the providers' billing or quota dashboards.

| Provider | Role | Get a key |
| --- | --- | --- |
| Google Gemini | Optional next-word assistance; speech recognition | [Google AI Studio](https://aistudio.google.com/apikey) |
| Groq | Speech recognition fallback | [Groq Console](https://console.groq.com/keys) |
| Cloudflare Workers AI | Speech recognition fallback | [REST API setup](https://developers.cloudflare.com/workers-ai/get-started/rest-api/) |
| OpenRouter | Optional next-word prediction through `openrouter/free` | [OpenRouter keys](https://openrouter.ai/keys) |
| whisper.cpp | Local speech recognition | Installed directly from Settings; no key |

Automatic mode uses local Whisper first, then configured Groq, Gemini and Cloudflare; cloud-preferred mode reverses the local/cloud priority. Explicit offline mode uses only local Whisper and does not upload audio. Model availability can change; use the built-in Gemini/Groq model-access check and consult provider documentation for actual quotas. OpenRouter's free router is not a speech provider and its free limits are variable. No other paid provider is silently enabled.

Gemini text prediction is off by default. With cloud text assistance enabled and user learning active, up to eight recent words of the current sentence may be sent to the configured provider for a low-confidence prediction. Responses occupy available positions; stale responses are discarded. Turning off cloud assistance cannot recall a request already transmitted. Installing Whisper does not remove the configured keys.

## Personalization and prediction architecture

The predictor indexes common dictionary words and personal vocabulary, generates typo candidates, then reranks up to forty candidates with local contextual and quality signals. Short prefixes prioritize everyday words and learned terms; longer prefixes can use the full dictionary. Because repetition strengthens personal weights, typing `пр` after repeatedly using `привіт` can bring it to the center. After a space, contextual sequences provide likely continuations such as `як ти`.

Learning is based on statistical counts, repeated context, correction choices, recency and user feedback. It does not store a full chronological transcript of every conversation. Predictions can be wrong, especially for sparse or unfamiliar context. Use a held-out set of conversations to measure individual prediction quality.

### Learn from a dialogue

Create UTF-8 `dialog.txt` in the data directory. The first line identifies the author to learn from; each subsequent line uses `Author: message`.

```text
Olena
Olena: Привіт, як ти?
Andrii: Усе добре.
Olena: Привіт, як ти сьогодні?
```

Select **Dictionaries → Learn from dialogue**. Only the selected author's messages contribute to the language memory. Import runs locally. Remove timestamps and sensitive information first; repeated imports increase counts. The original text file remains on disk.

### Move learning between computers

Use **Dictionaries → Export profile** for `memory.json` or `memory-work.json`. Import into the corresponding profile on the new installation. Exports include learned words, context, ranking preferences, hidden words and statistics; they are not encrypted and may contain private phrases. The import limit is 64 MB; dictionaries and `.shortcuts.txt` files are transferred separately. Duplicate word counts use the larger frequency and newer model parameters take precedence. Local SQLite backups preserve up to seven recent daily snapshots when a nonempty database is opened.

## Data and privacy

The default data directory is `HVK_Data` next to the executable, with `%LOCALAPPDATA%\HVK_Data` as a fallback. Existing installations with an adjacent configuration or database keep their location. Open it from **Settings → System → Data folder**.

| File or directory | Purpose |
| --- | --- |
| `config.ini` | Application settings and dictionary paths; API secrets live in Credential Manager |
| `*.dic`, `custom.dic` | Language resources and custom vocabulary |
| `hvk_context_memory.db`, `hvk_work.db` | SQLite personal and work memory |
| `*.shortcuts.txt` | User shortcut definitions |
| `memory.json`, `memory-work.json` | Optional unencrypted exported profile |
| `whisper/` | Verified local speech executable, dependencies and model files |
| `ai_usage.json`, `voice_history.json` | Unified provider counters and voice statistics; old `voice_stats.json` is migrated |

The application uses Windows global input hooks. Do not enter passwords or sensitive material while prediction/learning is active: automatic detection of protected inputs is best effort, not guaranteed. Use exclusions, pause learning or close the bar as appropriate. Changing the input target resets active context. Do not commit credentials, personal memory, imported dialogue, or temporary audio to Git.

## Developer guide

### Toolchain

- Windows x64
- Stable Rust, MSVC target (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools with Desktop development with C++ and Windows SDK

```powershell
cargo test --release
cargo build --release
```

The release binary is `target/release/hvk_ai_bar.exe`. [GitHub Actions](.github/workflows/build.yml) runs release-mode tests before packaging the executable. Test the actual Windows desktop, microphone and provider credentials separately from the automated suite.

### Module map

| File | Responsibility |
| --- | --- |
| [`main.rs`](src/main.rs), [`config.rs`](src/config.rs) | Startup, bootstrap, configuration and data directories |
| [`win_hvk.rs`](src/win_hvk.rs), [`overlay.rs`](src/overlay.rs) | Win32 window discovery, keyboard hooks, insertion, bar and commands |
| [`settings.rs`](src/settings.rs), [`skin.rs`](src/skin.rs) | Native compact settings, rendering, scale, keyboard-safe placement |
| [`dict_dl.rs`](src/dict_dl.rs), [`text.rs`](src/text.rs) | Dictionary retrieval, normalization and language selection |
| [`predictor.rs`](src/predictor.rs), [`quality.rs`](src/quality.rs), [`adaptive.rs`](src/adaptive.rs) | Candidate generation, contextual ranking, correction, feedback and metrics |
| [`capture.rs`](src/capture.rs), [`voice.rs`](src/voice.rs) | WASAPI capture, resampling, WAV lifecycle, Whisper installation, transcription and fallback |
| [`ai.rs`](src/ai.rs) | Optional cloud prediction, cache and stale-request protection |
| [`vault.rs`](src/vault.rs), [`focus.rs`](src/focus.rs), [`privacy.rs`](src/privacy.rs) | Credential storage, target checks and privacy safeguards |

### Verification and quality gates

- `cargo test --release`: context learning, two-letter ranking, spelling errors, wrong layouts, native menu geometry and controls, cancellation before uploads, resampling, 60/300/600-second WAV round-trips and temporary-audio cleanup.
- Live Windows smoke tests: first launch initializes dictionaries and SQLite; verify that the settings sheet does not overlap the on-screen keyboard; check focus, Enter and Escape in a local editor.
- Install a model from Settings and confirm the saved offline flag, model checksum and real microphone input. With explicit permission, test each configured cloud provider using a non-sensitive phrase.
- Measure Top-1/Top-3 after two characters, next-word hit rate, correction accuracy, p50/p95 latency, and offline transcription quality across CPU models. Do not describe these metrics as guaranteed accuracy without a documented benchmark.

This Rust edition is suitable for iterative Windows testing and distribution as a GitHub Actions artifact. Third-party API service availability, physical microphone behavior, DPI/monitor combinations and transcription accuracy still require device-level validation. Keep data and credentials outside the source repository.

### Voice proofreading

The existing **Smart punctuation** setting normalizes common spacing, capitalization, greeting commas and simple questions locally. It is rule-based, not an offline grammar model. In cloud mode, the optional **AI voice correction** switch sends the recognized transcript (not an additional audio upload) to the opted-in text router for conservative proofreading. It is off by default, explicitly confirmed, bounded by provider counters and timeouts; on failure or unsuitable output, the local transcript is used. Names, numbers, meaning and language should be preserved; check important messages before auto-sending. Offline speech never uses cloud proofreading; optional local Qwen can proofread short transcripts. The close button sits beside the language indicator on the left of the bar.

## Hybrid AI Engine

The AI Engine page offers automatic (local-first), strictly offline, and cloud-preferred modes. Prefix completion, typo correction, personal phrase history and contextual ranking always use the Rust predictor first. When confidence is low and slots are missing (or confidence is very low), opted-in Gemini / OpenRouter text providers can fill missing slots or replace one low-confidence slot. Uncached automatic requests are spaced by at least 12 seconds and cannot duplicate existing local suggestions. OpenRouter automatic predictions are limited to 30 of its 50 daily attempts. Strictly offline typing uses the Rust predictor; optional Qwen2.5 0.5B is reserved for transcript proofreading, avoiding cold model startup during typing. OpenRouter is restricted to `openrouter/free` with zero-retention routing; if no compliant endpoint is available it fails closed. Voice uses Whisper.cpp, Groq, Gemini and Cloudflare in the selected order. OpenRouter is not used to upload audio.

The local text model is optional: the settings button downloads the pinned official llama.cpp CPU archive and Qwen GGUF, supports resumed downloads, verifies both SHA-256 values, extracts the runtime and enables the model automatically. Allow roughly 500 MB of downloads and additional RAM. No API key is needed. Local model inference runs in a bounded worker; CPU speed and Ukrainian accuracy vary. The lightweight model is not a substitute for the instant Rust predictor.

Provider attempts, failures, successes, cooldowns and aggregate duration are tracked locally in `ai_usage.json` (no prompt or audio content). OpenRouter is capped at 50 attempts/day and 20/minute; Gemini and Groq have conservative application-side caps. Direct provider billing depends on the account and provider plan: these caps are not a guarantee of free billing. Use free-tier credentials and configure provider-side spending restrictions. Offline mode disables text and voice cloud requests. AI proofreading of dictation is opt-in, validates changes and falls back to local punctuation. No audio archive is retained.



## Development and licensing

CI checks rustfmt, Clippy, tests and release builds on Windows, including pull requests. Version tags matching v* publish a release after a successful build. Runtime archives verified by SHA-256 are extracted in Rust, without invoking PowerShell. The microphone streams bounded blocks to a background WAV writer; an overflow fails the recording rather than silently dropping audio. The application source is [MIT-licensed](LICENSE); bundled or downloaded third-party dictionaries, libraries, models and Hot Virtual Keyboard retain their own licenses.
