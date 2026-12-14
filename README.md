# talkmaster

A renderer for [PODML](https://git.moriz.net/rmoriz/podml) documents: it turns
an XML episode description into audio files, speech, chapter marks, and
advertising positions.

`talkmaster` is deliberately generic. It knows nothing about a particular show,
a particular voice vendor, or a particular feed. Everything it needs about the
episode — voices, text, timing, assets, credits — is in the PODML document and
its sibling assets. The renderer itself needs `ffmpeg` and `ffprobe` in `PATH`,
plus the credentials and the font listed under [Requirements](#requirements).

## Status

Early implementation. The vocabulary is parsed almost completely and the
pipeline runs end to end, but a few semantics are still stubs — see
[Known gaps](#known-gaps).

## Requirements

- Rust (edition 2024)
- `ffmpeg` and `ffprobe` in `PATH`
- An API key for the speech provider you name: `OPENAI_API_KEY`,
  `GEMINI_API_KEY` or `GOOGLE_API_KEY`, `ELEVENLABS_API_KEY`, or
  `OPENROUTER_API_KEY`. Also one for an
  `src="auto"` cover when the speech path does not already use that provider.
  Not needed for `--tts silent`, `src="card"`, `check`, an
  `openai-compatible` server that takes no key, or the macOS-only `apple`
  provider.
- A system font for `src="card"` covers, or `TALKMASTER_CARD_FONT` pointing at
  one.

## Binaries

Every green CI run on `main` refreshes
[the latest release](https://github.com/rmoriz/talkmaster/releases/latest)
with prebuilt binaries:

- `talkmaster-linux-x86_64.tar.gz` — Ubuntu 26.04 or later
- `talkmaster-linux-aarch64.tar.gz` — Ubuntu 26.04 or later, arm64
- `talkmaster-macos-aarch64.tar.gz` — Apple silicon
- `talkmaster-macos-x86_64.tar.gz` — Intel Macs
- `talkmaster-windows-x86_64.zip`

`ffmpeg` and `ffprobe` are still required at runtime. The archives are rebuilt
in place, so the release body names the commit they came from; `SHA256SUMS`
ships beside them.

### macOS: download with curl or wget, not with a browser

The macOS binaries are not signed with an Apple Developer ID and not notarized;
changing that needs a paid Apple Developer account. The binaries run fine as
they are — but only while macOS does not look at them. A browser download sets
the `com.apple.quarantine` attribute on the archive, the unpacker passes it on
to the extracted `talkmaster`, and Gatekeeper then refuses the unsigned program:
it is killed before it prints anything, and the dialog talks about Apple not
being able to verify the app or check it for malware. This is not a damaged
build, and it does not depend on which Mac or which version of macOS.

Fetch the archive from a shell instead. Neither `curl` nor `wget` sets the
attribute, and `tar` does not inherit it, so the binary starts without a
prompt:

```sh
$ base=https://github.com/rmoriz/talkmaster/releases/latest/download
$ name=talkmaster-macos-aarch64            # or talkmaster-macos-x86_64
$ curl -fLO "$base/$name.tar.gz"
$ curl -fLO "$base/SHA256SUMS"
$ shasum -a 256 -c SHA256SUMS --ignore-missing
$ mkdir -p "$name" && tar -xzf "$name.tar.gz" -C "$name"
$ ./$name/talkmaster --version
```

If the archive already arrived through a browser, drop the attribute instead of
downloading again — the file is the same:

```sh
$ xattr -d com.apple.quarantine talkmaster
```

What the binary is, is visible in either case: `codesign -dv talkmaster` reports
`flags=0x20002(adhoc,linker-signed)` and no team identifier, and
`spctl -a -vvv -t exec talkmaster` rejects it. The signature is the one the
linker applies on Apple silicon so the kernel loads the file at all; it says
nothing about who built it.

## Container

Multi-arch images for `linux/amd64` and `linux/arm64` live at
`ghcr.io/rmoriz/talkmaster`. They carry `ffmpeg`, `ffprobe`, and the card font,
and run as uid 1000 with `/work` as the working directory:

```sh
docker run --rm -v "$PWD:/work" -e OPENAI_API_KEY \
  ghcr.io/rmoriz/talkmaster:latest render episode.xml
```

The image is about 520 MB and contains a statically linked FFmpeg 9.1
(GPLv3), so no host packages are needed. The ffmpeg build and licence notice
live at `/usr/share/licenses/talkmaster/FFMPEG.md`.

`latest` moves only after both architectures pass a smoke test. A
`sha-<commit>` tag names one build, but it is published before that test runs —
prefer `latest`, or a `sha` tag from a green run. Untagged versions older than
seven days are pruned after each release. The package is private on first
publish: make it public in the package settings, and grant the repository Admin
under "Manage Actions access" so the cleanup can delete versions.

## Usage

```sh
# Parse and validate only; no network, no audio.
talkmaster check episode.xml

# Every asset with its credit, copyright, and source.
talkmaster bom episode.xml
talkmaster bom episode.xml --json --out bom.json

# Use named provider definitions from a specific file.
talkmaster check episode.xml --config studio.toml
talkmaster bom episode.xml --config studio.toml

# Render every output the document declares.
talkmaster render episode.xml

# Render with silence instead of speech (for layout tests).
talkmaster render episode.xml --tts silent

# Render with provider definitions from a specific file.
talkmaster render episode.xml --config studio.toml

# Ignore caches and redo everything.
talkmaster render episode.xml --force

# More requests in flight for a long document.
talkmaster render episode.xml --jobs 8

# Put outputs somewhere else.
talkmaster render episode.xml --out build/
```

`check` verifies the document against the schema-level structure and the
semantic rules (paths, references, priming, output compatibility). `render`
then synthesizes each speech unit, mixes the timeline, and encodes every
output.

### Verbosity

`-v` prints the stages on stderr, `-vv` adds every speech unit with its cache
state and the resolved timeline, `-vvv` adds the ffmpeg command and every clip
placement. The flag is global, so `talkmaster -vv render episode.xml` and
`talkmaster render -vv episode.xml` are the same. Setting `TALKMASTER_DEBUG`
also prints the ffmpeg command, even without `-vvv`. Stdout keeps the result
paths.

Exit code 1 means the document is invalid or rendering failed; the message
names the offending element or file.

## How it works

```
src/parse.rs      XML -> model, strict about unknown elements and attributes
src/validate.rs   semantic rules: paths, ids, anchors, priming, outputs
src/speech.rs     pronunciation, synthesis units, priming splits
src/tts.rs        jobs, cache, voice guard, and the OpenRouter backend
src/tts/config.rs  provider registry, talkmaster.toml, ${VAR} expansion
src/tts/request.rs shared POST with retries and provider error messages
src/tts/openai.rs  OpenAI and OpenAI-compatible requests, WAV sniffing
src/tts/gemini.rs  Gemini generateContent requests, base64 audio decoding
src/image.rs      generated covers: dispatch, cache, provider policy
src/image/card.rs  local card: font, wrapping, rasterising, PPM -> PNG
src/image/remote.rs OpenAI/Gemini image requests and response decoding
src/timeline.rs   sequence/parallel resolution, anchors, chapters, ads
src/mix.rs        ffmpeg filter graph: buses, gains, fades, ducking
src/encode.rs     output encoding, chapter metadata, cue sidecar
```

### Timing

The timeline is resolved after synthesis, because anchors such as
`begin="intro.end-1.2s"` need real durations. Sequences place children one
after another; parallel groups start them together and end according to
`endsync`. Elements with an `id` can be referenced from anywhere, including
forward references. Cycles are rejected.

### Speech units

One `<speech>` is one synthesis request, split further at `<isolate/>` and at
declared priming conflicts. Each unit is cached by a hash of its text, voice
identity, style, speed, pitch, and language; changing any of them produces a
new request, changing position or timing does not.

Units are independent and synthesized in parallel: `--jobs` (or
`TALKMASTER_JOBS`) sets how many requests are in flight, default 4. Because the
cache key covers everything that shapes the audio, finish order never matters —
only the assignment back to the timeline is sequential.

Every request also carries the unit's language (speech, voice, or episode
`lang`): `openrouter` gets the primary tag in a `language` field, and the
providers that take instructions (`openai`, `openai-compatible`, `openrouter`)
get a short directive appended (`Sprich Deutsch.`). A very short unit otherwise
gives the model little to infer from, and an English style hint can flip the
answer — a single German word once came back as an English interjection.

### Voice guard

Speech models do not always return the voice they were given: a request can come
back an octave or three semitones away, sometimes clearly in another register.
The guard measures the pitch of every unit and holds it against the median of
the same speaker's units so far. An outlier beyond 25 % is fetched again, at most
twice, and the attempt closest to the speaker stays — for cached units too, so a
bad take does not survive a re-render. A reference only exists after three
accepted units of that speaker, which leaves the first ones unjudged. Units that
stay off after the retries produce a warning instead of an error. `--no-voice-guard`
keeps every take; it is also the switch for `--tts silent`, where there is no
pitch to compare. The Apple backend is never judged either.

A second guard holds every take against its text: speech runs between roughly
25 and 8 characters per second, so a clip far outside that range is truncated or
answers something else. It is fetched again, at most twice; if no attempt fits,
the unit fails with its text instead of entering the mix. Cached takes go
through the same check, so a bad clip does not survive a re-render. Like the
pitch guard it only judges network backends.

### Providers

`provider` on a `<voice>` selects a backend:

| Kind | Request | Auth | Style field | Default base URL | Environment |
| --- | --- | --- | --- | --- | --- |
| `openai` | `POST {base}/audio/speech` | `Authorization: Bearer` | `instructions` (not sent for `tts-1`/`tts-1-hd`) | `https://api.openai.com/v1` | `OPENAI_API_KEY`, `OPENAI_BASE_URL` |
| `gemini` | `POST {base}/models/{model}:generateContent` | `x-goog-api-key` | `parts[].speech_metadata.style` | `https://generativelanguage.googleapis.com/v1beta` | `GEMINI_API_KEY` or `GOOGLE_API_KEY`, `GEMINI_BASE_URL` |
| `elevenlabs` | `POST {base}/text-to-speech/{voice_id}?output_format=pcm_24000` | `xi-api-key` | – | `https://api.elevenlabs.io/v1` | `ELEVENLABS_API_KEY`, `ELEVENLABS_BASE_URL` |
| `openrouter` | `POST {base}/audio/speech` | `Authorization: Bearer` | `instructions` and `language`; prompt-voice models embed the style in `input` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY`, `OPENROUTER_BASE_URL` |
| `openai-compatible` | `POST {base}/audio/speech` | `Authorization: Bearer` when a key is set | `instructions` | none, required | `TALKMASTER_TTS_ENDPOINT`, `TALKMASTER_TTS_API_KEY` |
| `apple` | local `say` | – | – | – | – |
| `silent` | – | – | – | – | – |

`provider="apple"` speaks through macOS `say` with a voice installed on the
machine. `name` must match `say -v '?'` exactly, including suffixes such as
`(Premium)` and `(Enhanced)`, because `say` silently falls back to the system
default for an unknown name; `talkmaster` checks every name before it
synthesizes anything. `model`, `style`, and `lang` are ignored for this kind,
and `speed` and `pitch` are applied by the mix as for every other backend.

```xml
<voice id="host" provider="apple" model="-" name="Anna (Premium)" lang="de-DE"/>
```

`provider="elevenlabs"` uses the voice **ID** from the ElevenLabs dashboard as
`name`, and `model` is passed as `model_id` (for example `eleven_v4`). The
response is requested as `pcm_24000` — 24 kHz mono, the pipeline's own format —
which the provider limits to 10,000 characters per unit. `style` and `lang` are
ignored for this kind, and `speed` and `pitch` are applied by the mix. Regional
hosts such as `api.eu.residency.elevenlabs.io` are selected with
`ELEVENLABS_BASE_URL` or a `[providers.<name>]` entry.

```xml
<voice id="host" provider="elevenlabs" model="eleven_v4" name="JBFqnCBsd6RMkjVDRZzb"/>
```

`TALKMASTER_TTS_API_KEY` is also the fallback key for every keyed kind.
`TALKMASTER_TTS_ENDPOINT` is the fallback base URL for the OpenAI-shaped kinds
(`openai`, `openrouter`, `openai-compatible`) and the only, hence required, base
URL for `openai-compatible`. A request is retried only for 429, 5xx, and a
transport failure, with growing pauses; every other failure is reported at once,
with the provider's own message when it has one.

Easy mode: `provider="openai"` needs only `OPENAI_API_KEY` and sends to
`https://api.openai.com/v1`. Gemini needs `GEMINI_API_KEY` (or `GOOGLE_API_KEY`)
and uses its API root. OpenRouter works as before. `openai-compatible` reads
`TALKMASTER_TTS_ENDPOINT` and, if the server wants one, `TALKMASTER_TTS_API_KEY`;
without a key no `Authorization` header is sent.

Enhanced mode: a `talkmaster.toml` next to the document, or named with
`--config`. Entries are per provider, never per voice: two voices share a source
by naming the same provider.

```toml
[providers.local]
kind = "openai-compatible"
base_url = "http://localhost:8000/v1"
api_key_env = "LOCAL_TTS_KEY"

[providers.studio]
kind = "openai"
base_url = "https://api.openai.com/v1"
api_key = "${OPENAI_API_KEY}"
```

`${VAR}` is expanded in `base_url`, `api_key`, and `api_key_env`; `kind` is
literal. A `${VAR}` inside `api_key_env` is resolved at load time; the variable
that `api_key_env` names, like one inside `api_key`, is read only when a request
is made, so a fully cached render needs no key. Unknown keys and unknown kinds
are errors too, so a typo cannot silently fall back to a default. An entry may
shadow a built-in name; the file wins.

Resolution is field by field: the config entry, then the environment for that
kind, then `TALKMASTER_TTS_ENDPOINT` / `TALKMASTER_TTS_API_KEY`, then the
built-in default base URL. A base URL ending in `/audio/speech` is accepted and
reduced to its base, so an old `TALKMASTER_TTS_ENDPOINT` value keeps working. A
full URL for any other route is treated as a base and will not reach the route
you meant.

`--tts` overrides the provider for every voice; the name is a built-in kind or a
provider entry. `--config` picks the file for `check`, `bom`, and `render`;
without it `TALKMASTER_CONFIG` is consulted, and the fallback is
`<document dir>/talkmaster.toml`. A missing default file is not an error.
Unknown providers are an error, not a fallback.

The cache key covers the backend kind and its base URL instead of the provider
name, so aliases that point at one endpoint share cached units and the first
render after upgrading re-synthesizes each cached unit once.

There is no Anthropic backend: the Claude API returns text and has no speech
endpoint.

OpenAI deprecates `tts-1`, `tts-1-hd`, and `gpt-4o-mini-tts` on 2027-01-06 and
points at the Realtime API, which is a different workflow. The `openai` backend
targets the speech route as it exists today. Compatible servers do not follow
OpenAI's model schedule and are unaffected.

`openrouter` sends `voice/@name` as the `voice` field and `@style` as
`instructions` — that is the contract for models with a voice catalogue. Models
without one reject both: they are listed in `PROMPT_VOICE_MODELS` and get the
description prepended to `input` instead, with the text in quotes. Those models
are asked for `wav` (their PCM header lies about rate and channel count) and the
answer is levelled to 24 kHz mono before it reaches the cache.

### Mixing

Voices, music/effects, and beds are mixed as separate buses. Beds duck under
voice using a sidechain compressor whose release is 120 ms: a bed that outlives
the last voice by only half a second has to be back at its own gain before its
fade-out, or the ending stays inaudible. Fades, gains, trims, and playback speed are
applied per clip. A bed with `loop="true"` is prepared once: its file is
crossfaded against itself by 20 ms, so the seam is click-free, and the result is
read without an end and cut at the bed's resolved length. The result is
normalized to the document's LUFS target.

The programme is mixed in windows of two minutes, in parallel: only the clips
that sound inside a window enter its graph, otherwise every clip would be padded
to the whole programme and summed at once — one core, minutes for an hour of
audio. Every window comes out exactly as long as it is, silence included, and the
postproduction chain then runs once over the joined programme so no envelope or
loudness step is reset at a seam.

Normalization is a measurement plus one constant gain, not the moving gain of
`loudnorm`: a linear gain leaves the dynamics of the mix alone and cannot step at
a window seam. The limiters sit behind it, and the last one holds the true peak a
decibel under the ceiling so the encoder's overshoot stays below it too.
`TALKMASTER_KEEP_PARTS=1` keeps the window files next to the mix for inspection.

### Generated covers

A show can ask for its cover instead of naming a file. `src` selects how:

```xml
<show name="Zwei Mikrofone">
  <artwork src="card" color="#1d2a35" credit="Cover generated by talkmaster"/>
</show>

<show name="Zwei Mikrofone">
  <artwork src="auto"
           prompt="flat illustration, two microphones on a warm desk, no text"
           provider="openai" model="gpt-image-2.5-flare"
           credit="Cover generated with gpt-image-2.5-flare"/>
</show>
```

A missing `<artwork>` still means no cover; nothing is generated because an
attribute was left out. `credit`, `copyright`, and `source` keep their meaning
and flow into the cues sidecar and `bom`. `prompt`, `provider`, and `model`
belong to `src="auto"`; `color` belongs to `src="card"`. Any of them on the
wrong variant, or on a file-backed artwork, is a `check` error.

`src="card"` draws a 1400×1400 card locally: solid background, the show name
wrapped and centred (up to four lines, then an ellipsis), the programme length
as `H:MM:SS` or `M:SS`, and the footer
`Generated using PODML.org by Talkmaster.org [GPLv3]`, scaled to fill the width
between the 60 px margins and anchored above the bottom margin. `color` is
`#rrggbb` (default `#80C460`) and is validated by `check`; the text switches to
near-black on light backgrounds. A card
needs no key, no network, and no drawtext filter; the glyphs come from a system
font found at `/System/Library/Fonts/Supplemental/Arial.ttf` (or Verdana,
SFNS), DejaVuSans/LiberationSans on Linux, or `C:\Windows\Fonts\arial.ttf`.
`TALKMASTER_CARD_FONT` overrides it with a single `.ttf` (no `.ttc`
collections); when no readable font exists, `check` fails and names that
variable. ffmpeg only encodes the finished frame to PNG.

`src="auto"` sends a prompt to an image model. `prompt`, `provider`, and
`model` are required; there are no hidden defaults, because image model names
change too often. `provider` accepts `openai`,
`openai-compatible`, `gemini`, or `openrouter`; `silent` cannot generate
images, and `check` resolves names through `talkmaster.toml` (a valid alias or
shadowed built-in) and rejects unknown providers. Credentials come from the
provider registry above, and keys stay lazy: `check` and a cached render need
none. Covers are square: OpenAI is asked for `1024x1024`, Gemini for
`aspect_ratio: "1:1"` and `image_size: "2K"`, and OpenRouter for
`aspect_ratio: "1:1"`. The OpenAI image endpoint omits `response_format` (the
gpt-image models return `b64_json` anyway); `openai-compatible` and OpenRouter
send `response_format: "b64_json"`. OpenRouter posts to `{base}/images`; its
base defaults to `https://openrouter.ai/api/v1` and `OPENROUTER_API_KEY` is the
key. Image requests are not retried — a second call would be billed twice — and
wait up to 300 seconds.

Both variants are produced after mixing and before encoding, because the card
needs the programme length. The result lands in the content-addressed cache at
`.talkmaster/cache/images/<hash>.png` and the render points the show artwork at
it, so artwork embedding and video still frames work unchanged. The hash covers
a format version plus everything that shapes the image: the variant; for a card
the title, length, colour, footer, and the resolved font (path and a hash of its
bytes); for `auto` the kind, base URL, model, and prompt. `--force` regenerates
the cover. A failed card or image request aborts
`render`; there is no fallback to a missing file. A generated cover lives on
the show: `image="card"` or `image="auto"` on an `<output>` is a check error.

The PODML standard and XSD define the generated values as an optional renderer
feature (PODML 1 §5.2.1): `show/artwork` may name `card` or `auto`, with
`prompt`, `provider`, `model`, and `color`. A renderer that does not support
them must reject the document with the value named.

### Bill of materials

`talkmaster bom` walks the document and prints every asset it references —
the cover, pools and their items, inline sounds, beds, and chapter images —
with the credits that apply. Pool-level credits fill in where an item has
none. A generated cover is listed as `card` or `auto`; an `auto` cover also
carries its prompt and model, and neither gets an invented human credit. The
default output is a Markdown table; `--json` emits the same data as JSON,
`--out` writes it to a file.

### Postproduction

An optional `<postproduction>` chain is applied to the mixed programme before
loudness normalization, in document order: high-pass, low-pass, equalizer
(peak or shelf), compressor, and limiter. A bass boost is a `low-shelf`
equalizer. The chain runs once; every output shares the mastered mix.

### Outputs and cues

Every `<output>` is encoded from the same mix. MP4 outputs carry chapter marks
and embedded artwork. Next to each output, `talkmaster` writes
`<file>.cues.json` with the resolved chapter times and advertising positions,
so a publisher can place markers or replace a filled ad without parsing the
document again. The sidecar also carries show notes and the credits attached
to the artwork and chapter images.

### Video outputs

`video="WIDTHxHEIGHT"` turns an MP4 output into a video for feeds that take no
bare audio, usually vertical (`1080x1920`). One still image covers the frame for
the whole programme and the mix stays the audio track, so nothing is
re-synthesized. The image is `image` on the output, otherwise the show artwork
(a generated cover counts, and is produced before encoding); without either,
`check` fails. A mismatched aspect ratio is padded with a
blurred copy of the image instead of being stretched. The picture is framed once
and only repeated afterwards — 10 fps is smooth enough for a still and keeps the
encode short. H.264 with `faststart`, audio unchanged from the mix. Chapter marks
are usually pointless in a feed player, so set `chapters="false"` there.

## Known gaps

- `<say-as>` is recognized, validated, and reported as a warning, but not yet
  transformed into spoken words.
- `pitch` is validated and part of the cache key, but not applied; `speed` is
  applied with `atempo` inside 0.5–2.
- Priming splits use a simple sentence splitter; abbreviations such as `Dr.`
  count as sentence ends.
- `endsync="first"` is implemented as "earliest child end"; a bed cannot be the
  `endsync` target.
- Only `mp4` carries chapters/artwork; other containers ignore them. Video
  outputs come from `mp4` only (`video` elsewhere is a check error).
- Gemini runs single-speaker: no multi-speaker mode, streaming, or voice
  design; one request per unit.
- Provider configuration is per provider, not per voice. A shared
  `talkmaster.toml` cannot give the same voice id two different sources; name
  two provider entries instead.
- No feed generation, upload, or chapter-image URL rewriting. Those belong to a
  publisher.

## Tests

```sh
cargo test
```

Unit tests cover duration and time parsing, sentence splitting, and the
timeline helper. Rendering tests need `ffmpeg` and are not part of the suite.

## License

GPL-3.0-or-later. See `LICENSE`.
