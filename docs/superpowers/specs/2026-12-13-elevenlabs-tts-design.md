# ElevenLabs speech backend

Date: 2026-12-13
Status: proposed

## Intent

Add ElevenLabs as a speech provider, so a document can use its voices in
production:

```xml
<voice id="host" provider="elevenlabs" model="eleven_v4" name="JBFqnCBsd6RMkjVDRZzb"/>
```

The API takes the voice **ID** in the path, not a name or a model. The document
therefore addresses the voice by ID, exactly as it names any other provider.

## Goals

1. `provider="elevenlabs"` and `--tts elevenlabs` render through
   `POST {base}/text-to-speech/{voice_id}?output_format=pcm_24000`.
2. `name` is the voice ID, used verbatim; `model` is passed as `model_id`.
   There is no lookup, no display-name resolution, and no alias table.
3. The response is raw 24 kHz mono PCM — exactly what the cache and the mix
   already use — so no ffmpeg step is involved.
4. The key comes from `ELEVENLABS_API_KEY`, then `TALKMASTER_TTS_API_KEY`, and
   travels in `xi-api-key`. A missing key fails when the first request is made,
   naming the variable.
5. `ELEVENLABS_BASE_URL` selects a regional host; the default is
   `https://api.elevenlabs.io/v1`.
6. A `[providers.<name>] kind = "elevenlabs"` entry works, and the cache,
   retries, and voice guard behave as for every network backend.
7. ElevenLabs error bodies (`{"detail":{"message": …}}`) are surfaced like the
   OpenAI and Gemini ones, through the shared error describer.

## Non-goals

- `GET /v1/voices`, display-name lookup, or per-voice aliases in the config.
- Streaming, WebSocket, request stitching, `previous_text`/`next_text`.
- Mapping PODML `style`, `speed`, or `pitch` onto `voice_settings`, and
  `language_code`. `speed` and `pitch` keep being applied by the mix; `style`
  and `lang` are ignored for this kind, as for Apple.
- A configurable output format. `pcm_24000` is the pipeline's format.
- Splitting units that exceed the provider's character limit.
- Any change to PODML or to the cache layout.

## Anti-goals

- Falling back to a default voice or model when one is missing or wrong; the
  provider's error is reported and the render fails.
- A second audio path: the response goes into the cache as PCM, like OpenAI's.
- Secrets in the document, or a required config file.

## Constraints

- Rust 2024, blocking `reqwest`, no new crates.
- Runtime errors are German; README, CLI help, and this document are English.
- Tests must pass without network. The request body, URL construction, and
  error unwrapping are tested offline.
- The unit text is sent as given. ElevenLabs documents a 10,000-character limit
  for `pcm_24000`; a longer unit fails with the provider's message, as an
  over-long unit does on the other backends.
- The voice ID is a path segment. It is percent-encoded when the request URL is
  built, so a malformed value fails as a provider error rather than a broken
  URL.

## Approach

**Chosen: a thin `Kind::ElevenLabs` backend.** `src/tts/elevenlabs.rs` builds the
path, sends `{text, model_id}` through the existing retrying POST helper, and
returns the body as PCM. Config resolution mirrors Gemini: one key variable, one
base variable, one default. Error unwrapping gains a `detail` arm in the shared
describer.

Rejected: display-name resolution via `/v1/voices` (an extra request, pagination,
ambiguous names, and cached-only renders cannot resolve); an alias table in
`talkmaster.toml` (reintroduces per-voice configuration the provider design
avoids); routing through `openai-compatible` (the route, the auth header, and
the body differ, so it would be a lie with extra steps).

## Design

### Kind and resolution

`Kind::ElevenLabs` ("elevenlabs") joins the built-in names.
`is_network()` is true, `requires_key()` is true, `key_env` is
`["ELEVENLABS_API_KEY", "TALKMASTER_TTS_API_KEY"]`, `base_env` is
`["ELEVENLABS_BASE_URL"]`, and the default base is
`https://api.elevenlabs.io/v1`. `auth_header()` is `xi-api-key` and the value is
the key without a `Bearer` prefix. `Backend::endpoint` stays unused for this
kind; the module builds its own URL.

### One unit

```json
POST {base}/text-to-speech/{voice_id}?output_format=pcm_24000
xi-api-key: <key>

{"text": "<unit text>", "model_id": "<voice/@model>"}
```

The URL is built with `reqwest::Url` so the ID is encoded. `output_format` is a
query parameter, not a body field. Nothing else is sent: no `voice_settings`,
no `language_code`.

The body is raw PCM. A body that begins with `RIFF` (a proxy or a changed API
answering with a WAV) is converted through the existing `to_mix_rate` instead of
being cached as samples.

### Errors

`request::describe_error` gains two lookups after the existing
`/error/message`: `/detail/message`, then a string `/detail`. That covers
ElevenLabs' validation and auth errors without special-casing the module.
Retries stay as they are: 429 and 5xx only.

### Guard, cache, parallelism

The guard judges this kind (`is_network()`), the cache key already covers kind,
base URL, model, and voice ID, and units run on the existing workers.

### Tests

- Config: `elevenlabs` parses and resolves with `ELEVENLABS_API_KEY`; a missing
  key names the variable; `ELEVENLABS_BASE_URL` and a config entry override the
  base; `xi-api-key` carries the key without `Bearer`.
- URL builder: exact path and query, trailing slash normalised, a voice ID with
  a space or slash percent-encoded.
- Body: exactly `text` and `model_id`.
- Error describer: `{"detail":{"message":…}}` and `{"detail":"…"}` are
  unwrapped; the existing `/error/message` and raw-body cases still pass.
- Response: raw PCM passes through; a `RIFF` body goes to `to_mix_rate`
  (skipped without ffmpeg).
- No test reaches the network.

## Documentation

README: requirements gain `ELEVENLABS_API_KEY`; the providers table gains an
`elevenlabs` row; a voice-ID example and a note that the ID comes from the
ElevenLabs dashboard; the `pcm_24000` format and its 10,000-character limit;
regional base URL. `--tts` help lists `elevenlabs`.

## Left to the builder

- The exact helper names in `elevenlabs.rs` and whether URL construction and the
  body live in one function.
- Whether the `RIFF` check reuses `openai::needs_conversion` or is written out.
- German wording beyond the key and provider messages, following existing style.

## Risks

- Voice IDs are opaque; a document is only readable with the dashboard open.
- The default output format is MP3, so a lost query parameter would silently
  change the bytes. The URL builder is pinned by a test.
- The provider is billed per character and the 10k limit applies per unit.
- Regional hosts are reachable only through `ELEVENLABS_BASE_URL` or a config
  entry; there is no automatic region detection.
