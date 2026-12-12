# Speech Backends Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a PODML document choose OpenAI, Gemini, OpenRouter, a configurable OpenAI-compatible endpoint, or silence per provider, with credentials resolved lazily.

**Architecture:** A new `src/tts/config.rs` turns a provider name into a `Backend { kind, base_url, api_key }`, from built-in defaults, environment variables, and an optional `talkmaster.toml` with `[providers.<name>]` entries. `src/tts.rs` keeps jobs, cache, voice guard, and dispatch, and delegates requests to per-backend modules sharing one retrying HTTP helper.

**Tech Stack:** Rust 2024, blocking `reqwest`, `serde_json`, `toml`, `base64`, `sha2`, `anyhow`.

**Spec:** `docs/superpowers/specs/2026-12-12-tts-providers-design.md`

## Global Constraints

- Tests must pass without network access; ffmpeg-dependent tests skip when ffmpeg is absent.
- Runtime error messages are German; identifiers, CLI help, and docs are English.
- No async runtime; backends run on the existing worker threads.
- PODML is untouched: `provider` stays an opaque string and no new attributes appear.
- Configuration is per provider, never per voice. No `[voices]` table.
- Provider identity (kind + base URL) is resolved while jobs are collected; API keys are read only when a request is made.
- A config entry wins over environment variables for the fields it sets.
- `TALKMASTER_TTS_ENDPOINT` is a base URL; a trailing `/audio/speech` is stripped before appending.
- Never silently fall back to another provider.

## Review Focus

- A document whose units are all cached must render with no API key at all; a key error may only appear when a request is needed. Pinned in Task 1 (`builtin_openai_resolves_without_reading_the_key`, `literal_key_expansion_is_deferred`).
- A compatible server that returns a RIFF/WAV body despite `response_format: "pcm"` must be converted, not wrapped in a second WAV header. Pinned in Task 2 (`riff_bodies_need_conversion`).
- A compatible server that needs no key must send no `Authorization` header, not an empty Bearer. Pinned in Task 1 (`compatible_without_a_key_sends_no_auth`).
- A legacy `TALKMASTER_TTS_ENDPOINT` ending in `/audio/speech` must not become `.../audio/speech/audio/speech`. Pinned in Task 1 (`legacy_full_endpoint_is_reduced_to_its_base`).
- A Gemini model that ignores the WAV request and returns headerless L16 must be accepted as little-endian, not swapped or rejected. Pinned in Task 3 (`headerless_audio_passes_through`).

---

### Task 1: Provider configuration and resolution

Replace the single endpoint/key with a provider registry that resolves names to a `Backend`. OpenRouter and silence keep working; nothing new talks to the network yet.

**Files:**
- Create: `src/tts/config.rs`
- Modify: `src/tts.rs` (Config, Collector, UnitJob, unit_key, dispatch, VoiceGuard, tests)
- Modify: `src/main.rs` (`Config::load` call)
- Modify: `Cargo.toml` (add `toml`)

**Interfaces:**
- Consumes: nothing from earlier tasks.
- Produces:
  - `Kind { Silent, OpenRouter, OpenAi, Gemini, OpenAiCompatible }` with `parse(&str) -> Option<Kind>`, `as_str(self) -> &'static str`, `is_network(self) -> bool`, `requires_key(self) -> bool`.
  - `ApiKey { None, Env(Vec<String>), Literal(String) }` with `get_with(&dyn Fn(&str) -> Option<String>) -> Result<Option<String>>` and `describe(&self) -> String`.
  - `Backend { pub kind: Kind, pub base_url: String, pub key: ApiKey }` with `endpoint(&self, model: &str) -> String`, `auth_header(&self) -> Result<Option<(&'static str, String)>>` (reads the real environment), and `auth_header_with(&self, env: &dyn Fn(&str) -> Option<String>) -> Result<Option<(&'static str, String)>>`.
  - `Providers` with `from_toml(&str, &dyn Fn(&str) -> Option<String>) -> Result<Providers>`, `load(root: &Path, explicit: Option<&Path>) -> Result<Providers>`, `resolve(&self, name: &str) -> Result<Backend>`, `resolve_with(&self, name: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Backend>`.
  - `tts::Config { pub providers: config::Providers, pub provider: Option<String>, pub force: bool, pub jobs: usize, pub voice_guard: bool }` and `Config::load(root: &Path, config_path: Option<&Path>) -> Result<Config>`.

- [ ] **Step 1: Add the TOML dependency**

Run: `cargo add toml`

Expected: `Cargo.toml` gains `toml = "..."` under `[dependencies]`.

- [ ] **Step 2: Write the failing tests**

Create `src/tts/config.rs` containing only the test module below, and add `mod config;` to `src/tts.rs`. Compilation fails until Step 3; that is the expected failure.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn builtin_openai_resolves_without_reading_the_key() {
        let backend = Providers::default().resolve_with("openai", &env_of(&[])).unwrap();
        assert_eq!(backend.kind, Kind::OpenAi);
        assert_eq!(backend.base_url, "https://api.openai.com/v1");
        assert!(backend.auth_header_with(&env_of(&[])).is_err());
    }

    #[test]
    fn config_entry_beats_the_environment_and_expands() {
        let text = r#"
[providers.local]
kind = "openai-compatible"
base_url = "${LOCAL_BASE}"
api_key_env = "LOCAL_KEY"
"#;
        let env = env_of(&[
            ("LOCAL_BASE", "http://127.0.0.1:9000/v1/"),
            ("TALKMASTER_TTS_ENDPOINT", "http://wrong.example/v1"),
        ]);
        let providers = Providers::from_toml(text, &env).unwrap();
        let backend = providers.resolve_with("local", &env).unwrap();
        assert_eq!(backend.base_url, "http://127.0.0.1:9000/v1");
        assert_eq!(backend.key, ApiKey::Env(vec!["LOCAL_KEY".to_string()]));
    }

    #[test]
    fn per_kind_environment_beats_the_global_override() {
        let env = env_of(&[
            ("OPENAI_BASE_URL", "http://a.example/v1"),
            ("TALKMASTER_TTS_ENDPOINT", "http://b.example/v1"),
        ]);
        let backend = Providers::default().resolve_with("openai", &env).unwrap();
        assert_eq!(backend.base_url, "http://a.example/v1");
    }

    #[test]
    fn legacy_full_endpoint_is_reduced_to_its_base() {
        let env = env_of(&[(
            "TALKMASTER_TTS_ENDPOINT",
            "https://openrouter.ai/api/v1/audio/speech",
        )]);
        let backend = Providers::default().resolve_with("openrouter", &env).unwrap();
        assert_eq!(backend.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(
            backend.endpoint("m"),
            "https://openrouter.ai/api/v1/audio/speech"
        );
    }

    #[test]
    fn compatible_needs_a_base() {
        let error = Providers::default()
            .resolve_with("openai-compatible", &env_of(&[]))
            .unwrap_err();
        assert!(error.to_string().contains("TALKMASTER_TTS_ENDPOINT"));
    }

    #[test]
    fn compatible_without_a_key_sends_no_auth() {
        let env = env_of(&[("TALKMASTER_TTS_ENDPOINT", "http://127.0.0.1:9000/v1")]);
        let backend = Providers::default()
            .resolve_with("openai-compatible", &env)
            .unwrap();
        assert_eq!(backend.auth_header_with(&env).unwrap(), None);
    }

    #[test]
    fn gemini_uses_its_own_base_and_header() {
        let env = env_of(&[("GOOGLE_API_KEY", "k")]);
        let backend = Providers::default().resolve_with("gemini", &env).unwrap();
        assert_eq!(
            backend.base_url,
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(
            backend.endpoint("gemini-3.8-flash-tts"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash-tts:generateContent"
        );
        assert_eq!(
            backend.auth_header_with(&env).unwrap(),
            Some(("x-goog-api-key", "k".to_string()))
        );
    }

    #[test]
    fn unknown_provider_is_an_error() {
        let error = Providers::default()
            .resolve_with("openaii", &env_of(&[]))
            .unwrap_err();
        assert!(error.to_string().contains("openaii"));
    }

    #[test]
    fn unknown_config_fields_and_kinds_are_rejected() {
        let env = env_of(&[]);
        assert!(Providers::from_toml("[providers.x]\nkind = \"openai\"\nbaseurl = \"x\"\n", &env).is_err());
        assert!(Providers::from_toml("[providers.x]\nkind = \"claude\"\n", &env).is_err());
    }

    #[test]
    fn literal_key_expansion_is_deferred() {
        let text = r#"
[providers.cloud]
kind = "openai"
api_key = "${OPENAI_API_KEY}"
"#;
        let providers = Providers::from_toml(text, &env_of(&[])).unwrap();
        let backend = providers.resolve_with("cloud", &env_of(&[])).unwrap();
        let error = backend.auth_header_with(&env_of(&[])).unwrap_err();
        assert!(error.to_string().contains("OPENAI_API_KEY"));
    }
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test config::`

Expected: compile error — `Kind`, `Providers`, `Backend`, and `ApiKey` do not exist.

- [ ] **Step 4: Implement `src/tts/config.rs`**

Implement exactly the interfaces above. Details the tests do not pin:

- Built-in names map through `Kind::parse`; anything else must exist in `providers` or the error is `unbekannter TTS-Anbieter: {name}`.
- Environment candidates, first set wins:
  - key: OpenRouter `OPENROUTER_API_KEY`, OpenAi `OPENAI_API_KEY`, Gemini `GEMINI_API_KEY` then `GOOGLE_API_KEY`, all with `TALKMASTER_TTS_API_KEY` last; OpenAiCompatible only `TALKMASTER_TTS_API_KEY`; Silent none.
  - base: OpenRouter `OPENROUTER_BASE_URL` then `TALKMASTER_TTS_ENDPOINT`; OpenAi `OPENAI_BASE_URL` then `TALKMASTER_TTS_ENDPOINT`; Gemini `GEMINI_BASE_URL`; OpenAiCompatible `TALKMASTER_TTS_ENDPOINT`; Silent none.
- Default base URLs: OpenAI `https://api.openai.com/v1`, OpenRouter `https://openrouter.ai/api/v1`, Gemini `https://generativelanguage.googleapis.com/v1beta`, compatible none, silent empty.
- Normalisation: trim whitespace and trailing `/`, strip a trailing `/audio/speech`, trim `/` again.
- `endpoint`: Gemini is `{base}/models/{model}:generateContent`; silent is the empty string; everything else is `{base}/audio/speech`.
- `auth_header_with`: Gemini uses `x-goog-api-key`; the other network kinds use `Authorization: Bearer {key}`. A missing key errors with `{variable} ist nicht gesetzt` only when `kind.requires_key()`; compatible returns `None`.
- `ApiKey::Literal` stores the raw string and expands `${VAR}` in `get_with`, so an unset variable fails at request time, not load time. `api_key_env` expands its variable name at load time.
- `Providers::from_toml` uses `serde` with `deny_unknown_fields` on the file and entry structs; `kind` is a string parsed through `Kind::parse`, with the valid names in the error.
- `Providers::load`: explicit path, else `TALKMASTER_CONFIG`, else `{root}/talkmaster.toml`; a missing default file yields an empty registry, a missing explicit file is an error.
- TOML errors include the file path: `konfiguration {path}: {source}`.
- Derive `Default` for `Providers`, `PartialEq`/`Eq` for `Kind` and `ApiKey`, and `Debug` for `Backend`; the tests rely on them.
- A missing required base URL errors with a message that names the provider and `TALKMASTER_TTS_ENDPOINT`, for example `für {name} fehlt base_url; setze TALKMASTER_TTS_ENDPOINT oder einen Eintrag in talkmaster.toml`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test config::`

Expected: all tests pass.

- [ ] **Step 6: Wire the registry into `src/tts.rs`**

- Replace `Config::from_env()` with `Config::load(root: &Path, config_path: Option<&Path>)`, reading `TALKMASTER_JOBS` as today and holding `providers: config::Providers`.
- `UnitJob` replaces `provider: String` with `backend: config::Backend`.
- `Collector::speech` resolves `config.provider.clone().unwrap_or_else(|| voice.provider.clone())` through `config.providers.resolve`, with context naming the speaker and provider.
- `unit_key` takes `backend: &Backend` and hashes `backend.kind.as_str()` and `backend.base_url` in place of the provider string.
- `synthesize_unit` dispatches on `backend.kind`; keep `silent` and `openrouter` behaviour, and `bail!("unbekannter TTS-Anbieter: {kind}")` for kinds that have no implementation yet (the compiler will force this match to be exhaustive once Tasks 2 and 3 land; until then handle OpenAi/Gemini/OpenAiCompatible with that bail).
- `VoiceGuard::judges` becomes `self.enabled && job.backend.kind.is_network()`.
- Update the trace line to print the provider name, `kind.as_str()`, and the base URL.
- Update the two existing `Config { .. }` literals in the tests to the new fields, and update `unit_key_separates_prompt_and_catalog_voices` to build two `Backend`s (same kind and base URL, different models) instead of passing a provider string.
- `src/main.rs`: `tts::Config::load(&root, None)?`.

- [ ] **Step 7: Run the whole suite**

Run: `cargo test`

Expected: every test passes, including the existing silent rendering and cache-reuse tests.

- [ ] **Step 8: Commit**

```bash
git add Cargo.toml Cargo.lock src/tts.rs src/tts/config.rs src/main.rs
git commit -m "Resolve TTS providers from a registry instead of one endpoint

Provider identity is resolved while jobs are collected; API keys are
read only when a request is made, so a fully cached document still
renders offline."
```

---

### Task 2: OpenAI and OpenAI-compatible backends

Add the shared OpenAI speech backend, selected by `Kind::OpenAi` and `Kind::OpenAiCompatible`.

**Files:**
- Create: `src/tts/request.rs`
- Create: `src/tts/openai.rs`
- Modify: `src/tts.rs` (`mod request; mod openai;`, dispatch, `to_mix_rate` visibility)
- Test: same files, `#[cfg(test)]` modules

**Interfaces:**
- Consumes: `config::{Backend, Kind}`, `model::Voice`, `to_mix_rate(&[u8]) -> Result<Vec<u8>>`, `Kind::is_network`.
- Produces:
  - `request::post_json(url: &str, auth: Option<(&'static str, String)>, body: &serde_json::Value) -> Result<Vec<u8>>`
  - `request::describe_error(status: u16, body: &[u8]) -> String`
  - `openai::synthesize(backend: &Backend, voice: &Voice, text: &str, style: Option<&str>) -> Result<Vec<u8>>`
  - `openai::body(kind: Kind, voice: &Voice, text: &str, style: Option<&str>) -> serde_json::Value`
  - `openai::needs_conversion(bytes: &[u8]) -> bool`

- [ ] **Step 1: Write the failing tests**

In `src/tts/openai.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::config::Kind;

    fn voice(model: &str, name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "openai".into(),
            model: model.into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn body_carries_pcm_voice_and_instructions() {
        let body = body(Kind::OpenAi, &voice("gpt-4o-mini-tts", "marin"), "Hallo.", Some("warm"));
        assert_eq!(body["model"], "gpt-4o-mini-tts");
        assert_eq!(body["input"], "Hallo.");
        assert_eq!(body["voice"], "marin");
        assert_eq!(body["response_format"], "pcm");
        assert_eq!(body["instructions"], "warm");
    }

    #[test]
    fn style_is_optional_and_tts1_never_gets_instructions() {
        let no_style = body(Kind::OpenAi, &voice("gpt-4o-mini-tts", "marin"), "Hallo.", None);
        assert!(no_style.get("instructions").is_none());
        let tts1 = body(Kind::OpenAi, &voice("tts-1", "alloy"), "Hallo.", Some("warm"));
        assert!(tts1.get("instructions").is_none());
        let compatible = body(Kind::OpenAiCompatible, &voice("tts-1", "alloy"), "Hallo.", Some("warm"));
        assert_eq!(compatible["instructions"], "warm");
    }

    #[test]
    fn riff_bodies_need_conversion() {
        assert!(needs_conversion(b"RIFF\x24\x00\x00\x00WAVE"));
        assert!(!needs_conversion(&[0x00, 0x01, 0x02, 0x03]));
    }
}
```

Also test the error unwrapping in `src/tts/request.rs`:

```rust
#[test]
fn provider_errors_are_unwrapped() {
    let body = br#"{"error":{"message":"model not found"}}"#;
    assert!(describe_error(404, body).contains("model not found"));
    assert!(describe_error(500, b"boom").contains("boom"));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test "openai::tests" "request::tests"`

Expected: compile error — the modules and functions do not exist.

- [ ] **Step 3: Implement `src/tts/request.rs`**

- Client: `reqwest::blocking::Client` with a 120 s timeout, built once per call.
- Headers: `Content-Type: application/json`, `User-Agent: talkmaster/0.1`, plus the auth pair when `Some`.
- Three attempts; retry only on 429 and 5xx with sleeps of 2 s, 4 s, 6 s; other non-success statuses fail immediately with `describe_error`.
- Success with an empty body is `leere Audio-Antwort`.
- Final failure is `Sprachausgabe scheitert: {last}`.
- `describe_error` parses `error.message` when the body is JSON, otherwise returns `HTTP {status}: {body lossy}`.

- [ ] **Step 4: Implement `src/tts/openai.rs`**

- `body`: JSON with `model`, `input`, `voice`, `response_format: "pcm"`; include `instructions` only when the style is non-empty and, for `Kind::OpenAi` only, the model is neither `tts-1` nor `tts-1-hd`.
- `synthesize`: `request::post_json(&backend.endpoint(&voice.model), backend.auth_header()?, &body(...))`, then if `needs_conversion(&bytes)` return `to_mix_rate(&bytes)`, else return the bytes.
- `needs_conversion`: `bytes.starts_with(b"RIFF")`.
- Make `to_mix_rate` `pub(crate)` in `src/tts.rs`.

- [ ] **Step 5: Wire the dispatch**

In `src/tts.rs`, `Kind::OpenAi | Kind::OpenAiCompatible` call `openai::synthesize(...)`. Add `mod openai;` and `mod request;`.

- [ ] **Step 6: Run the tests**

Run: `cargo test`

Expected: all pass. If ffmpeg is absent, the pitch tests skip as before.

- [ ] **Step 7: Commit**

```bash
git add src/tts.rs src/tts/openai.rs src/tts/request.rs
git commit -m "Render OpenAI and OpenAI-compatible speech

Compatible servers may answer a pcm request with a RIFF body, so the
response is sniffed and converted instead of being wrapped again."
```

---

### Task 3: Gemini backend

Add the Gemini TTS backend, selected by `Kind::Gemini`.

**Files:**
- Create: `src/tts/gemini.rs`
- Modify: `src/tts.rs` (`mod gemini;`, dispatch)
- Modify: `Cargo.toml` (add `base64`)

**Interfaces:**
- Consumes: `config::Backend`, `model::Voice`, `request::post_json`, `to_mix_rate`.
- Produces:
  - `gemini::synthesize(backend: &Backend, voice: &Voice, text: &str, style: Option<&str>) -> Result<Vec<u8>>`
  - `gemini::body(voice: &Voice, text: &str, style: Option<&str>) -> serde_json::Value`
  - `gemini::inline_audio(json: &serde_json::Value) -> Result<&str>`
  - `gemini::decode(bytes: &[u8]) -> Result<Vec<u8>>`

- [ ] **Step 1: Add the base64 dependency**

Run: `cargo add base64`

- [ ] **Step 2: Write the failing tests**

In `src/tts/gemini.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn voice(model: &str, name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "gemini".into(),
            model: model.into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn body_asks_for_wav_and_the_named_voice() {
        let body = body(&voice("gemini-3.8-flash-tts", "Kore"), "Hallo.", Some("ruhig"));
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Hallo.");
        assert_eq!(body["contents"][0]["parts"][0]["speech_metadata"]["style"], "ruhig");
        assert_eq!(body["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(body["generationConfig"]["responseFormat"]["audio"]["mimeType"], "AUDIO_WAV");
        assert_eq!(body["generationConfig"]["responseFormat"]["audio"]["sampleRate"], 24000);
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Kore"
        );
    }

    #[test]
    fn speech_metadata_is_omitted_without_style() {
        let body = body(&voice("gemini-3.8-flash-tts", "Kore"), "Hallo.", None);
        assert!(body["contents"][0]["parts"][0].get("speech_metadata").is_none());
    }

    #[test]
    fn inline_audio_finds_the_first_audio_part() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"candidates":[{"content":{"parts":[{"text":"x"},{"inlineData":{"data":"aGk="}}]}}]}"#,
        )
        .unwrap();
        assert_eq!(inline_audio(&json).unwrap(), "aGk=");
    }

    #[test]
    fn headerless_audio_passes_through() {
        let json: serde_json::Value =
            serde_json::from_str(r#"{"candidates":[{"content":{"parts":[{"inlineData":{"data":"aGk="}}]}}]}"#)
                .unwrap();
        let bytes = serde_json::to_vec(&json).unwrap();
        assert_eq!(decode(&bytes).unwrap(), b"hi".to_vec());
    }

    #[test]
    fn missing_audio_is_an_error() {
        let json: serde_json::Value =
            serde_json::from_str(r#"{"candidates":[{"content":{"parts":[{"text":"x"}]}}]}"#).unwrap();
        let bytes = serde_json::to_vec(&json).unwrap();
        assert!(decode(&bytes).is_err());
    }
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test "gemini::tests"`

Expected: compile error — the module and functions do not exist.

- [ ] **Step 4: Implement `src/tts/gemini.rs`**

- `body`: exactly
  ```json
  {
    "contents": [{"role": "user", "parts": [{"text": "...", "speech_metadata": {"style": "..."}}]}],
    "generationConfig": {
      "responseModalities": ["AUDIO"],
      "responseFormat": {"audio": {"mimeType": "AUDIO_WAV", "sampleRate": 24000}},
      "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": "..."}}}
    }
  }
  ```
  Omit `speech_metadata` when there is no non-empty style. Keep `speech_metadata` snake_case and the `generationConfig` fields camelCase; do not rename either.
- `inline_audio`: walk `candidates[0].content.parts[]`, return `inlineData.data` for the first part that has it; error `Gemini-Antwort ohne Audio` otherwise.
- `decode`: parse the JSON, take `inline_audio`, base64-decode with `base64::engine::general_purpose::STANDARD`, then `to_mix_rate` if `needs_conversion` (reuse `openai::needs_conversion` or a local equivalent), else return the bytes unchanged. Headerless bytes are already 24 kHz mono little-endian 16-bit; do not swap.
- `synthesize`: `request::post_json(&backend.endpoint(&voice.model), backend.auth_header()?, &body(...))` then `decode`.

- [ ] **Step 5: Wire the dispatch**

In `src/tts.rs`, `Kind::Gemini` calls `gemini::synthesize(...)`; add `mod gemini;`. The only remaining arm should be `Kind::Silent` and `Kind::OpenRouter`.

- [ ] **Step 6: Run the tests**

Run: `cargo test`

Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock src/tts.rs src/tts/gemini.rs
git commit -m "Render Gemini speech

Requests AUDIO_WAV so the response states its own sample format, and
only falls back to little-endian L16 when a model ignores the request."
```

---

### Task 4: CLI flag, README, and provider documentation

Expose `--config` and document the backends, environment variables, precedence, and the OpenAI deprecation.

**Files:**
- Modify: `src/main.rs` (Render args, help texts, pass the path)
- Modify: `README.md` (Requirements, How it works, Providers, Known gaps)

**Interfaces:**
- Consumes: `Config::load(root, Option<&Path>)` from Task 1.
- Produces: nothing later tasks depend on.

- [ ] **Step 1: Add the flag and pass it through**

In `Command::Render`, add:

```rust
/// Provider definitions (default: <document dir>/talkmaster.toml).
#[arg(long)]
config: Option<PathBuf>,
```

Thread it through `render(...)` and call `tts::Config::load(&root, config.as_deref())?`. Update the `--tts` help to: `Override the voice provider for every voice: openai, gemini, openrouter, openai-compatible, silent, or a provider from talkmaster.toml.`

- [ ] **Step 2: Verify the CLI**

Run: `cargo run --quiet -- render --help`

Expected: `--config <CONFIG>` and the new `--tts` text appear.

- [ ] **Step 3: Rewrite the README provider section**

Replace the current Providers subsection with:

- A table: kind, request, auth, style field, default base URL, environment variables.
- Easy mode: `provider="openai"` uses `OPENAI_API_KEY` and `https://api.openai.com/v1`; Gemini uses `GEMINI_API_KEY` and its API root; OpenRouter is unchanged; `openai-compatible` reads `TALKMASTER_TTS_ENDPOINT` and optional `TALKMASTER_TTS_API_KEY`.
- Enhanced mode: a `talkmaster.toml` example with `[providers.local]`, `[providers.studio]`, and a note that entries are per provider, never per voice.
- Precedence: config entry, per-kind environment, `TALKMASTER_TTS_ENDPOINT`/`TALKMASTER_TTS_API_KEY`, built-in default. Say that a legacy value ending in `/audio/speech` is accepted.
- `--tts` overriding every voice and `--config`/`TALKMASTER_CONFIG` choosing the file.
- A sentence that there is no Anthropic backend because the Claude API has no speech endpoint.
- The OpenAI deprecation note with the 2027-01-06 date and the fact that compatible servers are unaffected.
- Update Requirements: list the keys instead of only `OPENROUTER_API_KEY`.
- Update "How it works" to list `src/tts/config.rs`, `request.rs`, `openai.rs`, and `gemini.rs`; OpenRouter stays inside `src/tts.rs`.

- [ ] **Step 4: Run the documented checks**

Run: `cargo test`

Expected: all tests pass.

Run: `cargo run --quiet -- check <a document>` only if one exists in the tree; otherwise skip.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs README.md
git commit -m "Document the speech providers and add --config

The README now covers both modes: environment-only for the built-in
providers, and named provider entries per source."
```

---

## Self-Review Notes

- Spec section coverage: backend kinds (Tasks 1–3), request/response shapes (2–3), resolution and precedence (1), config file (1, 4), cache key (1), voice guard (1), HTTP/retries (2), code layout (1–3), docs (4), lazy credentials (1).
- Deliberately not implemented, per spec: Anthropic, Gemini multi-speaker/streaming/voice design, per-voice config, live network tests.
- Type names are consistent across tasks: `Kind`, `Backend`, `ApiKey`, `Providers`, `Config::load`, `request::post_json`, `openai::synthesize`, `gemini::synthesize`.
