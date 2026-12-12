# Speech backends: OpenAI, Gemini, and configurable OpenAI-compatible sources

Date: 2026-12-12
Status: proposed

## Intent

Today a PODML document can only get speech from OpenRouter or from local
silence. `src/tts.rs` holds the one backend, and `Config` carries one endpoint,
one key (`OPENROUTER_API_KEY`), and a `--tts` override for the whole document.

This change lets a document name its speech source per voice:

- the two large TTS APIs that clearly exist and are documented (OpenAI,
  Gemini), instead of reaching them through OpenRouter;
- any server that speaks OpenAI's `/audio/speech` protocol, local or hosted;
- named provider entries, so each provider name maps to its own kind, endpoint,
  and credentials, and two voices can reach two sources by naming two providers.

Configuration is per provider, not per voice. PODML already carries `provider`
on `<voice>`; the config file only says what that provider name means. A voice
never gets its own entry.

The common case stays configuration-free: a document that names `openai`,
`gemini`, `openrouter`, or `silent` works with nothing but the matching API key
in the environment.

Anthropic is out of scope: the Claude API returns text, has no speech endpoint,
and therefore cannot synthesize a voice. Nothing in this design pretends
otherwise.

## Goals

1. `provider="openai"` renders through `POST /v1/audio/speech`.
2. `provider="gemini"` renders through `models/{model}:generateContent` with
   `responseModalities: ["AUDIO"]`.
3. `provider="openai-compatible"` renders through any base URL that implements
   the OpenAI speech route.
4. A TOML file can define named providers (kind, base URL, credentials), and
   `<voice provider="name">` selects one. This is the enhanced mode: the unit of
   configuration is the provider, and a voice chooses a provider.
5. Without that file, the four built-in names read conventional environment
   variables — easy mode, one configuration shared by every voice using that
   provider.
6. The cache key, the voice guard, retries, and error reporting behave the same
   way for every network backend.
7. `openrouter` and `silent` keep working exactly as they do now, including
   `TALKMASTER_TTS_ENDPOINT`, `TALKMASTER_JOBS`, `--tts`, `--force`, and the
   cache directory.

## Non-goals

- Anthropic or any other vendor without a speech endpoint.
- Gemini multi-speaker mode, streaming, voice design, replication, or remixing.
  One request per unit, one voice per request.
- LLM text generation of any kind.
- Per-voice overrides keyed by voice id (`[voices.<id>]`). Voice ids repeat
  across episodes (`host`, `guest`), so a shared config would collide.
- Changing PODML. `provider` stays an opaque string; the document needs no new
  attributes and no new namespace.

## Anti-goals

- A required config file, account, or alias for the common path.
- Secrets inside PODML documents.
- Silently falling back to another provider when a key is missing; the render
  fails and names the provider and the missing variable.
- Two copies of the retry loop, one per backend.

## Constraints

- Rust 2024, blocking `reqwest`, no async runtime. Backends run on the existing
  worker threads.
- `cargo test` must pass without network access and without ffmpeg (the pitch
  tests already skip when ffmpeg is missing).
- Runtime error messages are German, matching the rest of `src/tts.rs`; CLI help
  and documentation stay English.
- OpenAI deprecates `tts-1`, `tts-1-hd`, and `gpt-4o-mini-tts` on 2027-01-06 and
  points at the Realtime API, which is a different workflow. The `openai`
  backend therefore targets the documented speech route as it exists today and
  is also the protocol used by compatible servers, which do not follow OpenAI's
  model schedule. If OpenAI removes the route, only that vendor's entries stop
  working; the compatible backend is unaffected.
- Gemini's REST JSON mixes casing: `contents[].parts[].speech_metadata` is
  snake_case (as the official REST examples show), while `generationConfig`,
  `responseModalities`, `speechConfig`, and `voiceConfig` are camelCase. Follow
  the documented shapes literally; do not "normalise" them.

## Approaches considered

1. **Provider entries in a TOML file (chosen).** `[providers.<name>]` with a
   kind, base URL, and key source. A voice selects one with its existing
   `provider` attribute; several voices can share one provider. The document
   stays valid PODML, the config stays outside the document, and easy mode needs
   no file at all.
2. **Voice-id overrides.** `[voices.<id>]` sets endpoint and key for a voice id.
   Closest to the literal request, but voice ids are episode-local and repeat
   across shows, so a config shared by two episodes would silently apply one
   show's endpoint to another's `host`.
3. **Environment only.** Built-in providers plus one generic
   `openai-compatible` endpoint; no aliases, no file. Smallest change, but it
   makes "every voice gets its own source" impossible, which was an explicit
   requirement.

Approach 1 was chosen because it satisfies both modes with one mechanism: the
absence of a file is easy mode, the presence of provider entries is enhanced
mode, and the provider stays the only thing a voice has to name.

## Design

### Backend kinds

| Kind | Default base URL | Request | Auth | Voice | Style | Response |
| --- | --- | --- | --- | --- | --- | --- |
| `openai` | `https://api.openai.com/v1` | `POST {base}/audio/speech` | `Authorization: Bearer` | `voice` | `instructions` | `pcm`, 24 kHz mono |
| `openai-compatible` | none; required | same as `openai` | Bearer, omitted when no key | `voice` | `instructions` | `pcm`; sniff RIFF |
| `openrouter` | `https://openrouter.ai/api/v1` | same as today | Bearer | `voice`, or prompt text for `PROMPT_VOICE_MODELS` | `instructions` | `pcm`; `wav` for prompt models |
| `gemini` | `https://generativelanguage.googleapis.com/v1beta` | `POST {base}/models/{model}:generateContent` | `x-goog-api-key` | `speechConfig.voiceConfig.prebuiltVoiceConfig.voiceName` | `parts[].speech_metadata.style` | base64 WAV; fall back to L16 LE |
| `silent` | – | – | – | – | – | local silence |

A backend is a small value: `kind`, resolved `base_url`, optional `api_key`.
Jobs clone it; it contains no document state.

### Request bodies

OpenAI and OpenAI-compatible:

```json
{
  "model": "<voice/@model>",
  "input": "<unit text>",
  "voice": "<voice/@name>",
  "response_format": "pcm",
  "instructions": "<style>"
}
```

`instructions` is omitted without a style. For the `openai` kind it is also
omitted for `tts-1` and `tts-1-hd`, which predate the prompt controls and may
reject the field; compatible servers get it whenever a style exists, because
their model names say nothing about what they accept. `speed` is not sent: the
pipeline already applies it in the mix and divides unit durations on assignment,
and sending it as well would apply it twice. `response_format: "pcm"` is the raw
24 kHz 16-bit mono stream the cache stores.

If the response body begins with `RIFF` (a compatible server that ignores
`pcm`, or returns wav anyway), run it through the existing `to_mix_rate`
ffmpeg filter; otherwise treat the bytes as raw PCM. This replaces the current
assumption that a `pcm` request always returns headerless samples.

Gemini:

```json
{
  "contents": [{
    "role": "user",
    "parts": [{
      "text": "<unit text>",
      "speech_metadata": { "style": "<style>" }
    }]
  }],
  "generationConfig": {
    "responseModalities": ["AUDIO"],
    "responseFormat": { "audio": { "mimeType": "AUDIO_WAV", "sampleRate": 24000 } },
    "speechConfig": {
      "voiceConfig": {
        "prebuiltVoiceConfig": { "voiceName": "<voice/@name>" }
      }
    }
  }
}
```

`speech_metadata` is omitted without a style; an empty part is fine otherwise.
`prebuiltVoiceConfig.voiceName` is used instead of the newer `voiceConfig.voice`
because it is accepted by both the 3.8 models and the older preview models; the
document names the model, so the backend should not gate on it.

Response: take `candidates[0].content.parts[]`, find the part with
`inlineData.data`, base64-decode it. The request asks for `AUDIO_WAV` explicitly
rather than relying on the model generation's default (3.8 is WAV, 3.1 preview
was headerless L16). A WAV body states its own rate, channel count, and sample
order, so it goes through `to_mix_rate` and none of that has to be guessed. Only
if a model ignores the override and returns headerless bytes are they taken as
24 kHz mono 16-bit little-endian, which is what Google's audio-format table
documents for `AUDIO_L16`. No byte swap is attempted: the WAV path makes the
question moot, and a wrong swap would turn every unit into noise.

On a non-2xx response, surface `error.message` when the JSON has one; otherwise
the status and the body.

OpenRouter keeps its current shape, including the prompt-voice models that put
the description and quoted text into `input` and ask for `wav`.

### Provider resolution

Names resolve to a backend in this order, first match winning field by field:

1. `[providers.<name>]` entry in the config file.
2. Built-in defaults for the four built-in names.
3. Environment for that kind: `OPENAI_API_KEY` / `OPENAI_BASE_URL`,
   `GEMINI_API_KEY` or `GOOGLE_API_KEY` / `GEMINI_BASE_URL`,
   `OPENROUTER_API_KEY` / `OPENROUTER_BASE_URL`.
4. Global `TALKMASTER_TTS_ENDPOINT` / `TALKMASTER_TTS_API_KEY`.
5. The built-in default base URL from the table.

A config entry wins over the environment for the fields it sets, so a committed
`talkmaster.toml` can pin an endpoint while the key still comes from the
environment. Within an entry, `api_key` and `api_key_env` are alternatives;
`api_key` wins if both are present. `api_key_env` names a variable that is read
when a request is made, not while jobs are collected.

Resolution happens in two stages. While the job list is built, only the backend
identity is resolved — kind and base URL — because that is all the cache key
needs. Credentials are looked up in the request helper, at the moment a unit is
about to be sent. A document whose units are all cached therefore renders
offline without any key, exactly as it does today, and a missing key fails only
where the network would have been used, including a guard retry. The error names
the provider and the variable.

`openai-compatible` has no default base URL and no required key: local servers
often run without auth. If no key is resolved, no `Authorization` header is
sent. Every other network kind requires a key and fails with the variable it
looked for (`OPENAI_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`).

`--tts <name>` still overrides the provider for every voice. In enhanced mode
the name may be a provider entry; in easy mode it is a built-in. An unknown name
is an error that mentions the config file.

`silent` ignores endpoint and key. `TALKMASTER_TTS_ENDPOINT` is a base URL like
every other endpoint setting, and applies to the OpenAI-shaped kinds (`openai`,
`openrouter`, `openai-compatible`); Gemini is redirected with `GEMINI_BASE_URL`
or a provider entry. Before the route is appended, a trailing `/audio/speech` is
stripped, so a value written for the old full-endpoint semantics keeps working
instead of turning into `…/audio/speech/audio/speech`.

### Config file

Discovery: `--config <path>` on `render`, else `TALKMASTER_CONFIG`, else
`<document dir>/talkmaster.toml`. A missing default file is not an error; a
missing file named explicitly is.

```toml
[providers.local]
kind = "openai-compatible"
base_url = "http://localhost:8000/v1"
api_key_env = "LOCAL_TTS_KEY"

[providers.studio]
kind = "openai"
base_url = "https://api.openai.com/v1"
api_key = "${OPENAI_API_KEY}"

[providers.narrator]
kind = "gemini"
api_key_env = "GEMINI_API_KEY"
```

- `${VAR}` is expanded in every string value; an unset variable is an error
  naming it.
- Unknown keys and unknown `kind` values are errors (`deny_unknown_fields`), so
  a typo does not silently fall back.
- An entry may shadow a built-in name (`openai`, `gemini`, `openrouter`,
  `openai-compatible`, `silent`); the file wins.
- `base_url` must not end in a slash after normalisation so the path append is
  unambiguous. For `gemini`, the base is the API root, not a full model URL.
- The file contains no document data; models and voice names still come from
  `<voice>`.
- There is deliberately no `[voices]` table. A voice is configured by naming a
  provider; two voices that should share a source share a provider entry, and
  two that should not, name two entries.

### Cache key

`unit_key` currently hashes the provider string. It becomes a hash of the
backend kind and resolved base URL plus the existing model, name, style, lang,
speed, pitch, and prompt-vs-catalogue flag. Two aliases that point at the same
endpoint therefore share cached units; a different endpoint does not. This
invalidates existing cache entries once; re-rendering fills them again.

### Voice guard

`VoiceGuard::judges` currently special-cases `provider == "openrouter"`. It
becomes "every backend except `silent`", since every network backend returns
speech whose register can drift. The measuring and retry logic stays as is.

### HTTP and retries

One shared helper posts a JSON body with the resolved headers and returns
status plus bytes. It keeps the current behaviour: 120 s timeout, three
attempts, 429 and 5xx retried with 2 s, 4 s, 6 s pauses, other statuses fail
immediately with the status and body. Gemini's error JSON is unwrapped before
reporting. Empty bodies are an error.

### Code layout

- `src/tts.rs` — jobs, cache, guard, assignment, dispatch to a backend.
- `src/tts/config.rs` — TOML structs, `${VAR}` expansion, name resolution,
  environment lookup.
- `src/tts/request.rs` — shared POST with retries and error extraction.
- `src/tts/openai.rs` — OpenAI body/response, shared by `openai-compatible`.
- `src/tts/gemini.rs` — Gemini body/response/decoding.
- `src/tts/openrouter.rs` — the existing OpenRouter code, moved.
- `src/main.rs` — `--config`, pass the document root into config loading,
  update `--tts` help.

`write_wav`, `wav_duration`, `to_mix_rate`, and the pitch code stay in
`src/tts.rs`.

### Tests

- Config parsing: alias with kind/base/key env; `${VAR}` expansion; unknown
  field and unknown kind rejected; `openai-compatible` without `base_url`
  rejected; shadowing a built-in.
- Resolution precedence using an injected environment lookup (not `std::env`,
  so tests stay parallel-safe): config beats env, per-kind beats global,
  defaults last; missing key names the variable; compatible without key sends no
  auth; a legacy `…/audio/speech` override is normalised to its base.
- A fully cached document renders with no keys at all (the collector resolves
  identity only), and a missing key surfaces when a unit actually needs the
  network.
- Request builders: OpenAI body has `response_format: pcm`, includes
  `instructions` only with a style and not for `tts-1`/`tts-1-hd`; Gemini body
  has `responseModalities: ["AUDIO"]`, `responseFormat` `AUDIO_WAV` at 24 kHz,
  `prebuiltVoiceConfig.voiceName`, and `speech_metadata` only with a style.
- Response handling: raw PCM passes through; RIFF goes to the converter;
  Gemini base64 is decoded, a missing part is an error, and a non-WAV fallback
  is treated as little-endian.
- Cache key differs across kinds and base URLs, matches across aliases.
- `--tts` unknown name errors.
- Existing tests continue to pass (silent rendering, duplicate reuse, pitch
  guard).

Network calls themselves are not part of the suite. A live smoke test per
backend is optional, needs the user's keys, and is not part of the deliverable;
if one is run, it is a manual step and the Google error body names any rejected
field.

### Documentation

README gains a providers table with the request shape and environment
variables, a `talkmaster.toml` example, the resolution order, and the
OpenAI deprecation note. Requirements no longer say `OPENROUTER_API_KEY` is the
only key. `--tts` help lists the built-in names and mentions aliases.

## What's left to the builder

- Exact module boundaries within the list above; merging small files is fine.
- Whether `to_mix_rate` gains a raw-PCM fast path or stays ffmpeg-only.
- Pure formatting, clippy, and the order of tests.
- The wording of the German runtime errors, following existing style.

## Risks

- OpenAI's speech models are deprecated for January 2027. The backend is
  still correct for today's API and for compatible servers; the README says so.
- Gemini's JSON field casing is inconsistent in its own docs. The design
  follows the published REST examples and pins them with offline tests. A live
  check needs a key and the user's approval; without one, a rejected field would
  surface only on the first real render, where Google's error body names it.
- `TALKMASTER_TTS_ENDPOINT` keeps working for values that end in
  `/audio/speech`, because that suffix is stripped. A full URL for any other
  route is now treated as a base and will not do what it used to; the README
  says so.
