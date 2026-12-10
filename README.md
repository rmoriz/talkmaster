# talkmaster

A renderer for [PODML](https://git.moriz.net/rmoriz/podml) documents: it turns
an XML episode description into audio files, speech, chapter marks, and
advertising positions.

`talkmaster` is deliberately generic. It knows nothing about a particular show,
a particular voice vendor, or a particular feed. Everything it needs is in the
PODML document and its sibling assets.

## Status

Early implementation. The vocabulary is parsed almost completely and the
pipeline runs end to end, but a few semantics are still stubs — see
[Known gaps](#known-gaps).

## Requirements

- Rust (edition 2024)
- `ffmpeg` and `ffprobe` in `PATH`
- An `OPENROUTER_API_KEY` for speech synthesis, unless you render with
  `--tts silent`

## Usage

```sh
# Parse and validate only; no network, no audio.
talkmaster check episode.xml

# Every asset with its credit, copyright, and source.
talkmaster bom episode.xml
talkmaster bom episode.xml --json --out bom.json

# Render every output the document declares.
talkmaster render episode.xml

# Render with silence instead of speech (for layout tests).
talkmaster render episode.xml --tts silent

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
src/tts.rs        provider backends and the WAV cache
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
pitch to compare.

### Providers

`provider` on a `<voice>` selects a backend:

| Provider | Behaviour |
| --- | --- |
| `openrouter` | `POST /api/v1/audio/speech`, `response_format: pcm`, 24 kHz mono |
| `silent` | local silence, for tests and layout work |

`openrouter` sends `voice/@name` as the `voice` field and `@style` as
`instructions` — that is the contract for models with a voice catalogue. Models
without one reject both: they are listed in `PROMPT_VOICE_MODELS` and get the
description prepended to `input` instead, with the text in quotes. Those models
are asked for `wav` (their PCM header lies about rate and channel count) and the
answer is levelled to 24 kHz mono before it reaches the cache.

`--tts` overrides the provider for every voice. `TALKMASTER_TTS_ENDPOINT`
overrides the endpoint. Unknown providers are an error, not a fallback.

### Mixing

Voices, music/effects, and beds are mixed as separate buses. Beds duck under
voice using a sidechain compressor. Fades, gains, trims, and playback speed are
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

### Bill of materials

`talkmaster bom` walks the document and prints every asset it references —
the cover, pools and their items, inline sounds, beds, and chapter images —
with the credits that apply. Pool-level credits fill in where an item has
none. The default output is a Markdown table; `--json` emits the same data as
JSON, `--out` writes it to a file.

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
re-synthesized. The image is `image` on the output, otherwise the show artwork;
without either, `check` fails. A mismatched aspect ratio is padded with a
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
