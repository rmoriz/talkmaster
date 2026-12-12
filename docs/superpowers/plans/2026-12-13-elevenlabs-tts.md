# ElevenLabs TTS Backend Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add an `elevenlabs` speech provider that renders PODML units through `POST /v1/text-to-speech/{voice_id}?output_format=pcm_24000`.

**Architecture:** A new `Kind::ElevenLabs` resolves like the other keyed backends (`xi-api-key`, one base URL) and dispatches to `src/tts/elevenlabs.rs`. That module builds the URL from the base and the voice ID, sends `{text, model_id}` through the existing retrying POST helper, and returns the body as raw PCM. The shared error describer learns ElevenLabs' `detail` shape.

**Tech Stack:** Rust 2024, blocking `reqwest`, `serde_json`, no new crates.

**Spec:** `docs/superpowers/specs/2026-12-13-elevenlabs-tts-design.md`

## Global Constraints

- Rust 2024, blocking `reqwest`, no async runtime, no new crates.
- Runtime errors are German; README, CLI help, and docs are English.
- `cargo test --locked` must pass without network access.
- The provider's output format is fixed at `pcm_24000` (24 kHz mono s16 little-endian), the pipeline's own format; no ffmpeg unless the body is a WAV.
- `voice_id` is percent-encoded into the path; only `text` and `model_id` go in the body.
- The key comes from `ELEVENLABS_API_KEY`, then `TALKMASTER_TTS_API_KEY`, and travels in `xi-api-key` without a `Bearer` prefix.
- Base default is `https://api.elevenlabs.io/v1`; `ELEVENLABS_BASE_URL` or a config entry overrides it.
- No `GET /v1/voices`, no display-name lookup, no alias table, no streaming.
- PODML is untouched: `provider` stays an opaque string, no new attributes.

## Review Focus

1. A lost `output_format` query would make the API return MP3, which the cache would store as PCM and play as noise. Pinned in Task 2 (`request_url_carries_the_voice_path_and_pcm_format`).
2. A missing key must fail and name `ELEVENLABS_API_KEY`, not send an empty header. Pinned in Task 1 (`elevenlabs_needs_a_key`).
3. `xi-api-key` must carry the key raw, never `Bearer <key>`. Pinned in Task 1 (`elevenlabs_resolves_with_its_key_and_base`).
4. A voice ID containing `/` or a space must be encoded, not reshape the path. Pinned in Task 2 (`request_url_encodes_the_voice_id`).
5. ElevenLabs' `detail.message` and string `detail` must be readable without breaking OpenAI/Gemini unwrapping. Pinned in Task 2 (`elevenlabs_errors_are_unwrapped`; existing `provider_errors_are_unwrapped` stays green).
6. A proxy or API change answering with a RIFF/WAV body must be converted, not cached as samples. Pinned in Task 2 (`a_riff_body_is_converted`).

---

### Task 1: The `elevenlabs` kind, key, and base URL

**Files:**
- Modify: `src/tts/config.rs` (kind, environment, auth, resolution; tests)

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `Kind::ElevenLabs` with `as_str() == "elevenlabs"`, `is_network() == true`, `requires_key() == true`, `auth_header() == "xi-api-key"`.
  - Resolution reading `ELEVENLABS_API_KEY` / `TALKMASTER_TTS_API_KEY` and `ELEVENLABS_BASE_URL`, default base `https://api.elevenlabs.io/v1`.

- [ ] **Step 1: Write the failing tests**

Add to `src/tts/config.rs` tests:

```rust
#[test]
fn elevenlabs_resolves_with_its_key_and_base() {
    let env = env_of(&[("ELEVENLABS_API_KEY", "xi-key")]);
    let backend = Providers::default()
        .resolve_with("elevenlabs", &env)
        .unwrap();
    assert_eq!(backend.kind, Kind::ElevenLabs);
    assert_eq!(backend.base_url, "https://api.elevenlabs.io/v1");
    assert!(Kind::ElevenLabs.is_network());
    assert!(Kind::ElevenLabs.requires_key());
    assert_eq!(
        backend.auth_header_with(&env).unwrap(),
        Some(("xi-api-key", "xi-key".to_string()))
    );
}

#[test]
fn elevenlabs_needs_a_key() {
    let backend = Providers::default()
        .resolve_with("elevenlabs", &env_of(&[]))
        .unwrap();
    let error = backend.auth_header_with(&env_of(&[])).unwrap_err();
    assert!(error.to_string().contains("ELEVENLABS_API_KEY"), "{error}");
}

#[test]
fn elevenlabs_base_env_and_entry_override_the_default() {
    let env = env_of(&[
        (
            "ELEVENLABS_BASE_URL",
            "https://api.eu.residency.elevenlabs.io/v1/",
        ),
        ("ELEVENLABS_API_KEY", "k"),
    ]);
    let backend = Providers::default()
        .resolve_with("elevenlabs", &env)
        .unwrap();
    assert_eq!(
        backend.base_url,
        "https://api.eu.residency.elevenlabs.io/v1"
    );

    let providers = Providers::from_toml(
        "[providers.studio]\nkind = \"elevenlabs\"\nbase_url = \"https://api.us.elevenlabs.io/v1\"\n",
        &env_of(&[]),
    )
    .unwrap();
    let studio = providers.resolve_with("studio", &env_of(&[])).unwrap();
    assert_eq!(studio.kind, Kind::ElevenLabs);
    assert_eq!(studio.base_url, "https://api.us.elevenlabs.io/v1");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test elevenlabs`
Expected: compile failure — no `Kind::ElevenLabs`.

- [ ] **Step 3: Implement the kind**

In `src/tts/config.rs`:

- Add `ElevenLabs` to `enum Kind`, after `Gemini`.
- `NAMES` becomes seven entries; insert `"elevenlabs"` after `"gemini"`.
- `parse`: `"elevenlabs" => Kind::ElevenLabs`; `as_str`: `Kind::ElevenLabs => "elevenlabs"`.
- `is_network`: unchanged; `ElevenLabs` is not in the exclusion list.
- `requires_key`: `matches!(self, Kind::OpenRouter | Kind::OpenAi | Kind::Gemini | Kind::ElevenLabs)`.
- `key_env`: `Kind::ElevenLabs => &["ELEVENLABS_API_KEY", "TALKMASTER_TTS_API_KEY"]`.
- `base_env`: `Kind::ElevenLabs => &["ELEVENLABS_BASE_URL"]`.
- `default_base`: `Kind::ElevenLabs => Some("https://api.elevenlabs.io/v1")`.
- `auth_header`: `Kind::ElevenLabs => "xi-api-key"`.
- `auth_header_with`, the value match: `Kind::Gemini | Kind::ElevenLabs => key`, everything else keeps `Bearer {key}`.
- No change to `default_key` or `base_for`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test elevenlabs`
Expected: 3 passed.

Run: `cargo test --locked`
Expected: the whole suite passes.

- [ ] **Step 5: Commit**

```bash
git add src/tts/config.rs
git commit -m "Resolve the ElevenLabs provider kind"
```

---

### Task 2: Request URL, body, errors, and dispatch

**Files:**
- Create: `src/tts/elevenlabs.rs`
- Modify: `src/tts.rs` (`mod elevenlabs;` and the dispatch arm)
- Modify: `src/tts/request.rs` (`describe_error`; tests)

**Interfaces:**
- Consumes: `Kind::ElevenLabs` and `Backend` from Task 1.
- Produces:
  - `pub fn request_url(base: &str, voice_id: &str) -> String`
  - `pub fn body(voice: &Voice, text: &str) -> serde_json::Value`
  - `pub fn as_pcm(bytes: &[u8]) -> Result<Vec<u8>>`
  - `pub fn synthesize(backend: &Backend, voice: &Voice, text: &str) -> Result<Vec<u8>>`

- [ ] **Step 1: Write the failing tests**

Create `src/tts/elevenlabs.rs` with only this test module, and add `mod elevenlabs;` to `src/tts.rs` beside the other module lines.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn voice(name: &str) -> crate::model::Voice {
        crate::model::Voice {
            id: "v".into(),
            provider: "elevenlabs".into(),
            model: "eleven_v4".into(),
            name: name.into(),
            style: None,
            speed: None,
            pitch: None,
            lang: None,
        }
    }

    #[test]
    fn request_url_carries_the_voice_path_and_pcm_format() {
        assert_eq!(
            request_url("https://api.elevenlabs.io/v1", "JBFqnCBsd6RMkjVDRZzb"),
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=pcm_24000"
        );
        assert_eq!(
            request_url("https://api.elevenlabs.io/v1/", "JBFqnCBsd6RMkjVDRZzb"),
            "https://api.elevenlabs.io/v1/text-to-speech/JBFqnCBsd6RMkjVDRZzb?output_format=pcm_24000"
        );
    }

    #[test]
    fn request_url_encodes_the_voice_id() {
        assert_eq!(
            request_url("https://x/v1", "a b/c"),
            "https://x/v1/text-to-speech/a%20b%2Fc?output_format=pcm_24000"
        );
    }

    #[test]
    fn body_carries_text_and_model_only() {
        assert_eq!(
            body(&voice("JBFqnCBsd6RMkjVDRZzb"), "Hallo."),
            serde_json::json!({"text": "Hallo.", "model_id": "eleven_v4"})
        );
    }

    #[test]
    fn raw_pcm_passes_through() {
        let pcm = vec![1u8, 2, 3, 4];
        assert_eq!(as_pcm(&pcm).unwrap(), pcm);
    }

    fn have_ffmpeg() -> bool {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn a_riff_body_is_converted() {
        if !have_ffmpeg() {
            eprintln!("übersprungen: kein ffmpeg");
            return;
        }
        let path =
            std::env::temp_dir().join(format!("talkmaster-elevenlabs-{}.wav", std::process::id()));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.1",
                "-ar",
                "8000",
                "-ac",
                "2",
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let wav = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let pcm = as_pcm(&wav).unwrap();
        assert!(!pcm.is_empty());
        assert!(!pcm.starts_with(b"RIFF"));
        assert_eq!(pcm.len() % 2, 0);
    }
}
```

Add to `src/tts/request.rs` tests:

```rust
#[test]
fn elevenlabs_errors_are_unwrapped() {
    let nested = br#"{"detail":{"status":"invalid_request","message":"voice_id not found"}}"#;
    let described = describe_error(404, nested);
    assert!(described.starts_with("HTTP 404: "), "{described}");
    assert!(described.contains("voice_id not found"), "{described}");

    let plain = br#"{"detail":"invalid api key"}"#;
    assert!(describe_error(401, plain).contains("invalid api key"));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test elevenlabs_errors` and `cargo test request_url_carries`
Expected: `elevenlabs_errors` fails on the message (the raw body is printed), and the URL/body tests fail to compile — `request_url`, `body`, and `as_pcm` not found.

- [ ] **Step 3: Implement the error lookup**

In `request.rs`, `describe_error` checks `/error/message`, then `/detail/message`, then a string `/detail`, before falling back to the raw body.

- [ ] **Step 4: Implement the module**

Add to `src/tts/elevenlabs.rs` above the tests:

```rust
use anyhow::Result;
use serde_json::{Value, json};

use crate::model::Voice;
use crate::tts::config::Backend;
use crate::tts::to_mix_rate;

use super::request;

/// The API takes the voice ID in the path and the format as a query parameter.
/// `pcm_24000` is the pipeline's own format; the default would be MP3.
pub fn request_url(base: &str, voice_id: &str) -> String {
    format!(
        "{}/text-to-speech/{}?output_format=pcm_24000",
        base.trim_end_matches('/'),
        encode_segment(voice_id)
    )
}

fn encode_segment(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

pub fn body(voice: &Voice, text: &str) -> Value {
    json!({
        "text": text,
        "model_id": voice.model,
    })
}

pub fn synthesize(backend: &Backend, voice: &Voice, text: &str) -> Result<Vec<u8>> {
    let url = request_url(&backend.base_url, &voice.name);
    let bytes = request::post_json(&url, backend.auth_header()?, &body(voice, text))?;
    as_pcm(&bytes)
}

/// The body is raw PCM. A RIFF header means a proxy or the API answered with a
/// container after all; that has to be decoded rather than cached as samples.
pub fn as_pcm(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(b"RIFF") {
        to_mix_rate(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}
```

- [ ] **Step 5: Dispatch in `src/tts.rs`**

Add `mod elevenlabs;` and, in `synthesize_unit`'s match:

```rust
config::Kind::ElevenLabs => elevenlabs::synthesize(&job.backend, &job.voice, &job.text),
```

- [ ] **Step 6: Run the tests**

Run: `cargo test elevenlabs`
Expected: 5 passed (the RIFF test skips without ffmpeg) on any platform.

Run: `cargo test --locked`
Expected: the whole suite passes.

- [ ] **Step 7: Commit**

```bash
git add src/tts.rs src/tts/elevenlabs.rs src/tts/request.rs
git commit -m "Render speech through ElevenLabs"
```

---

### Task 3: Documentation and CLI help

**Files:**
- Modify: `README.md` (Requirements, Providers table and paragraph)
- Modify: `src/main.rs` (`--tts` help)

**Interfaces:**
- Consumes: nothing.
- Produces: nothing.

- [ ] **Step 1: Update the help text**

In `src/main.rs`, the `--tts` doc comment becomes:

```rust
/// Override the voice provider for every voice: openai, gemini, elevenlabs, openrouter, openai-compatible, apple, silent, or a provider from talkmaster.toml.
```

- [ ] **Step 2: Update the README**

- Requirements: add `ELEVENLABS_API_KEY` to the key list.
- Providers table: add

  ```markdown
  | `elevenlabs` | `POST {base}/text-to-speech/{voice_id}?output_format=pcm_24000` | `xi-api-key` | – | `https://api.elevenlabs.io/v1` | `ELEVENLABS_API_KEY`, `ELEVENLABS_BASE_URL` |
  ```

- Paragraph after the table: `name` is the voice **ID** from the ElevenLabs dashboard, `model` is the `model_id` (for example `eleven_v4`); `style` and `lang` are ignored, `speed`/`pitch` are applied by the mix; the response is `pcm_24000` (24 kHz mono), and `pcm_24000` has a 10,000-character limit per unit; regional hosts use `ELEVENLABS_BASE_URL`. Example:

  ```xml
  <voice id="host" provider="elevenlabs" model="eleven_v4" name="JBFqnCBsd6RMkjVDRZzb"/>
  ```

- [ ] **Step 3: Verify**

Run: `cargo run --quiet -- render --help | grep -o 'elevenlabs'`
Expected: `elevenlabs`

Run: `cargo test --locked`
Expected: the whole suite passes.

- [ ] **Step 4: Commit**

```bash
git add README.md src/main.rs
git commit -m "Document the ElevenLabs speech backend"
```
