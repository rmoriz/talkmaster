# Apple TTS backend

Date: 2026-12-12
Status: proposed

## Intent

Add Apple's built-in speech synthesis as another provider kind, so a PODML
document can render speech locally with no key and no network:

```xml
<voice id="host" provider="apple" model="-" name="Anna (Premium)" lang="de-DE"/>
```

The user decides whether the installed Apple voice is good enough; the backend
only has to make every installed voice reachable and fail honestly when it
cannot deliver it. macOS Premium and Enhanced German voices (`Anna (Premium)`,
`Petra (Premium)`, `Petra (Enhanced)`, `Markus (Enhanced)`) are installed and
are the intended use.

## Goals

1. `provider="apple"` and `--tts apple` render through `/usr/bin/say`.
2. `name` is the exact `say -v '?'` voice name; an unknown name fails before
   any unit is synthesized, because `say` itself does not fail.
3. No key, no endpoint, no config file required. A `[providers.<name>]` entry
   with `kind = "apple"` also works when a document wants an alias.
4. Cached units behave as everywhere else; a document whose units are all
   cached renders without invoking `say` at all.
5. `speed` and `pitch` keep being applied by the mix, not by the backend.
6. On a non-macOS host, rendering an uncached Apple unit fails with one clear
   message instead of a missing-binary error.

## Non-goals

- Siri and Personal Voice (not reachable through `say`), `AVSpeechSynthesizer`,
  any compiled helper.
- `say`'s rate (`-r`), SSML/markup, or native pitch control.
- Reading `style`, `model`, or `lang` for Apple. They are ignored, as they are
  for `silent`.
- Changes to PODML or to the cache layout.

## Anti-goals

- Silently speaking with the default voice when the requested one is missing.
  `say -v Nichtvorhanden` exits 0 and uses the fallback, so this backend must
  check names itself.
- A second audio path: Apple output goes through the same `to_mix_rate` and
  `write_wav` as every other backend.
- A required config file, a key, or a network call.

## Constraints

- Rust 2024, blocking, no async runtime. `say` runs on the existing worker
  threads.
- Runtime errors are German; README, CLI help, and this document are English.
- `cargo test` must pass without network and without ffmpeg. Apple tests are
  skipped unless `/usr/bin/say` exists and the test voice is installed, so the
  Linux CI compiles them and skips them.
- `say` needs an explicit `--file-format`; an `.wav` suffix alone is rejected
  with `Opening output file failed: fmt?`.
- `say` cannot write to stdout (`-o /dev/stdout` fails), so a temp file is
  required.
- `say`'s WAV carries an `FLLR` chunk after `fmt `; stripping a fixed 44-byte
  header would corrupt the audio. Use the existing ffmpeg converter.
- Voice names may contain spaces and parentheses, and padding is variable, so
  the voice list is parsed as: strip from `#`, trim, split off the trailing
  locale token, keep the rest as the name.

## Approach

**Chosen: a thin `say` backend with voice validation.** A new `Kind::Apple`
dispatches to `src/tts/apple.rs`, which validates the requested voice names
against `say -v '?'`, writes text to `say` on stdin, has `say` write a
24 kHz mono 16-bit WAV to a temp file, and normalises it through `to_mix_rate`
into the raw PCM every backend returns. Nothing else in the pipeline changes.

Rejected: parsing the WAV ourselves (needs a real chunk parser for `FLLR`, and
buys only one process per unit); a Swift helper around `AVSpeechSynthesizer`
(unlocks Siri/Personal Voice at the cost of a signed binary and an
authorization flow, which this feature does not need).

## Design

### Kind and resolution

`Kind::Apple` ("apple") joins the built-in names. `is_network()` stays false,
`requires_key()` false, no key or base-URL environment variables, default base
URL empty like `silent`. A config entry may use or shadow the name:

```toml
[providers.studio]
kind = "apple"
```

`base_url` is optional and ignored for this kind.

### Voice validation

Validation happens in `synthesize_all` after the job list is collected and
before `execute`: gather the distinct `name`s of Apple jobs that are not
cached. If there are any, run `say -v '?'` once, parse it, and fail with every
unknown name in one German error that suggests `say -v '?'`. All-cached Apple
documents therefore skip the check, and a typo never waits behind other
rendering work.

### One unit

```
say -v "<name>" --file-format=WAVE --data-format=LEI16@24000 -f - -o <temp>
```

Text goes over stdin, so argument-length and quoting never matter. The temp
file lives next to the unit's cache file and includes the unit key and process
id; it is removed after reading and on error. A non-zero exit fails with the
voice name and `say`'s stderr; an empty temp file fails like an empty HTTP
body.

The WAV is converted by `to_mix_rate` and then wrapped by the existing
`write_wav`, exactly as a WAV response from a compatible server is.

### Guard, cache, parallelism

`VoiceGuard` only judges `is_network()` kinds, so Apple is not judged: the
synthesizer is deterministic per voice, and there is no drift to correct.
`unit_key` already hashes kind, base URL, model, name, style, lang, speed, and
pitch; distinct names and kinds therefore never share a cache entry. `say`
processes run in parallel on the existing workers.

## Tests

- `apple` parses as a kind and resolves without a key, endpoint, or config
  entry; a config entry with `kind = "apple"` resolves too.
- Voice-list parsing, pinned to real lines: `Anna … de_DE`, `Anna (Premium)`,
  `Eddy (Deutsch (Deutschland))`, `Petra (Premium)`.
- An unknown name is reported, and several unknown names are reported together.
- A cached Apple document never runs `say` (injected/fake list provider or a
  cache from a previous run).
- A non-macOS build returns the German macOS-only error for an uncached unit.
- A live unit test, skipped unless `say` and the voice exist: produces PCM,
  not WAV, and non-empty output.
- The existing suite (silent, duplicate reuse, pitch guard) stays green.

## Documentation

README: requirements say Apple needs no key and macOS only; the providers table
gains an `apple` row; a voice-name example with parentheses; `--tts` help lists
`apple`.

## Left to the builder

- Temp-file naming and cleanup mechanics.
- Whether the parsed voice list is cached in a `OnceLock`.
- Exact German error wording, following existing style.
- Whether `apple::ensure_voices` lives in `apple.rs` or `config.rs`.

## Risks

- macOS changes the `say -v '?'` format or the fallback behaviour; the parser
  and the validator pin today's shape with tests.
- Voice availability is per machine; a document naming a Premium voice only
  works where that voice is installed. The error says so.
- Several `say` processes at once are fine but use CPU; `--jobs` already
  controls that.
