# Code Quality Cleanup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Resolve the compiler/Clippy warnings and code smells from the 2026-12-16 Rust review without changing rendered output.

**Architecture:** Small, independently verifiable refactors in the existing binary crate: remove dead code and suppressed parameters, unify user-facing wording, hoist repeated regex compilation, share one HTTP client, isolate the card test from global environment mutation, split two oversized functions, and gate CI on warning-free Clippy.

**Tech Stack:** Rust 2024 edition, `anyhow`, `regex`, `reqwest` blocking client, Cargo, GitHub Actions, Forgejo Actions.

**Spec:** Findings from the 2026-12-16 code review, reproduced in the task descriptions below.

## Global Constraints

- No change to rendered audio, images, cues, or cache keys.
- Keep existing English CLI error style; all new/changed messages use English.
- Preserve accepted PODML syntax: `<description>`, `<show kind="...">`, and `<say-as match="...">` must still parse and be validated as before.
- Production tests must pass with `cargo test --locked`; formatting must pass with `cargo fmt --check`.
- Do not adopt the full BeautifulRust pedantic profile; its cast lints conflict with intentional audio/pixel arithmetic. The CI Clippy gate uses default Clippy warnings with `-D warnings`.

## Review Focus

- XML text containing tabs/newlines/Unicode whitespace must normalize to one ASCII space per whitespace run.
- Invalid priming or pronunciation regexes must still fail with contextual errors instead of being silently skipped.
- A shared HTTP client must be reused across requests while every request still carries its own headers and timeout.
- Card force/cache tests must run in parallel without mutating process-global environment variables.
- Removing dead schema-backed model fields must not stop `<description>`, `kind`, or `say-as/@match` from parsing/validating.

---

### Task 1: Remove dead code and clear compiler/Clippy warnings

**Files:**
- Modify: `src/main.rs:1`, `src/main.rs:132`
- Modify: `src/model.rs`
- Modify: `src/parse.rs`
- Modify: `src/tts.rs`
- Modify: `src/image/card.rs`
- Modify: `src/bom.rs`
- Modify: `src/speech.rs`
- Modify: `src/timeline.rs`
- Modify: `src/validate.rs`

**Interfaces:**
- Consumes: existing parsed `Episode`, `Show`, `Container`, `PronRule`, `UnitJob`, and `Layout` types.
- Produces: `bom::build(episode: &Episode) -> Vec<Entry>`; `speech::split_conflicts(episode: &Episode, text: &str) -> Result<Vec<String>>`; `timeline::Resolver::leaf(&mut self, start: f64, node: &Node) -> Result<f64>`; `timeline::Resolver::explicit_end(&mut self, path: &[usize]) -> Result<f64>`; `validate::check_timing(node: &Node, ids: &HashSet<String>) -> Result<()>`.

- [ ] **Step 1: Baseline the warning set**

Run: `cargo clippy --all-targets --all-features -- -D warnings`
Expected: FAIL with the 12 existing warnings (`providers` unused, collapsible `if`s, needless borrow, `chunks_exact`, test import/constant assertion).

- [ ] **Step 2: Remove `#![allow(dead_code)]` and resolve every resulting dead-code warning**

Delete `#![allow(dead_code)]` in `src/main.rs:1`. Apply these exact removals/annotations:

- Delete `Episode.description`, `Show.kind`, `Container.style`, `Ad::is_empty`, `Node::timing_mut`, `EndsKind`, `PronRule::SayAs.pattern`, and `IdMap` from `src/model.rs`.
- In `src/parse.rs`, keep `<description>` accepted in the ordered element match but discard its text; keep `"kind"` in `parse_show`'s allowed attribute list but do not store it; stop setting `style` on `Container`; keep `say-as` requiring `match` via `let _ = required(child, "match")?;` while only storing `interpret`.
- Update struct literals in `src/parse.rs`, `src/image.rs`, `src/image/card.rs`, and constructors in `src/bom.rs`/`src/tts.rs` tests after removing those fields.
- Delete `Config::load` in `src/tts.rs:31-37`.
- Remove `UnitJob.pitch` and its assignments in `Collector::speech` and the `apple_job` test helper; keep the local `pitch` used for key generation/warning.
- Annotate `card::identity` and the three `Layout` measurement methods with `#[cfg(test)]` because only tests use them.
- Remove dead parameters and their suppressors:
  - `bom::build(episode: &Episode)`; update `main.rs:132` and `bom` tests.
  - `speech::split_conflicts(episode: &Episode, text: &str)` and its call site; delete `let _ = speech;`.
  - `Resolver::leaf(&mut self, start: f64, node: &Node)` and its call site; delete `let _ = path;`.
  - `Resolver::explicit_end(&mut self, path: &[usize])` and its three call sites.
  - `check_timing(node: &Node, ids: &HashSet<String>)` and its call site; delete the unused `episode` argument.
  - Delete `let _ = root;` in `check_outputs`.

- [ ] **Step 3: Fix the remaining mechanical Clippy warnings**

- Collapse nested `if`s in `src/speech.rs:83,199` and `src/validate.rs:22,40,75,93,100,121` using let-chains.
- Pass `container` instead of `&container` in `src/timeline.rs:138`.
- Replace `chunks_exact(2)` in `src/tts.rs:574` with the Clippy-recommended constant-size chunk form (`as_chunks::<2>().0`, mapping `[u8; 2]` via `i16::from_le_bytes`).
- In `src/timeline.rs` tests, remove the unused `use super::*;` and write the constant assertion as `const { assert!(crate::parse::SPLICE_GAP > 0.0 && crate::parse::SPLICE_GAP < 0.5) };`.

- [ ] **Step 4: Add a schema-acceptance regression test**

In `src/parse.rs` tests, add a test that parses a document containing `<description>Text</description>`, `<show name="Minimal" kind="podcast"/>`, and `<say-as match="123" interpret-as="digits"/>` inside `<pronunciation>` and asserts parsing succeeds and the `SayAs` rule keeps its `interpret` value. This proves dead-field cleanup kept accepted PODML syntax working.

- [ ] **Step 5: Verify and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```
Expected: all pass with no warnings.

```bash
git add src
git commit -m "Remove dead code and fix compiler warnings"
```

---

### Task 2: Unify user-facing messages in English

**Files:**
- Modify: `src/timeline.rs:301`
- Modify: `src/encode.rs:155`
- Modify: `src/tts/config.rs:279,282`
- Modify: `src/main.rs:208`

**Interfaces:**
- Consumes: existing error contexts and warning output.
- Produces: unchanged control flow with these exact strings: `"unknown pool: {}"`, `"encoder thread panicked"`, `"configuration {}: {error}"` (both sites), and `"warning: {warning}"`.

- [ ] **Step 1: Add a regression test for configuration error wording**

In `src/tts/config.rs` tests, add:
```rust
#[test]
fn missing_configuration_error_is_english() {
    let path = std::env::temp_dir().join(format!(
        "talkmaster-missing-config-{}.toml",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let error = Providers::load(std::env::temp_dir().as_path(), Some(&path))
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("configuration "), "{error}");
    assert!(error.contains("No such file"), "{error}");
}
```
If the OS error text differs on Windows, assert only the `configuration ` prefix.

- [ ] **Step 2: Run the test and confirm it fails**

Run: `cargo test --locked missing_configuration_error_is_english`
Expected: FAIL because the message starts with `konfiguration `.

- [ ] **Step 3: Replace the five German strings**

Apply the exact replacements listed in Interfaces.

- [ ] **Step 4: Verify no German CLI strings remain and commit**

Run:
```bash
! rg -n "unbekannter Pool|Encoder-Thread|konfiguration |warnung:" src
cargo fmt --check
cargo test --locked
```
Expected: `rg` finds nothing; tests pass.

```bash
git add src
git commit -m "Use English for all CLI errors and warnings"
```

---

### Task 3: Stop recompiling regexes per text unit

**Files:**
- Modify: `src/parse.rs:660-665`
- Modify: `src/speech.rs`
- Modify: `src/parse.rs` tests
- Modify: `src/speech.rs` tests

**Interfaces:**
- Consumes: parsed `Episode`, `Conflict`, `PronRule`.
- Produces in `src/speech.rs`:
  - `struct Rules<'a>` with `fn compile(episode: &'a Episode) -> Result<Self>`, `fn pronounce(&self, lang: &str, text: &str, warned: &mut Vec<String>) -> String`, `fn mode_for(&self, speech: &Speech, text: &str) -> Result<PrimingMode>`, `fn split_conflicts(&self, text: &str) -> Result<Vec<String>>`.
  - Keep `pub fn pronounce(episode: &Episode, lang: &str, text: &str, warned: &mut Vec<String>) -> Result<String>` as a wrapper that compiles once and delegates.

- [ ] **Step 1: Add parser whitespace test**

In `src/parse.rs` tests, add:
```rust
#[test]
fn collapses_whitespace_runs_in_speech_text() {
    let padded = DOCUMENT.replace(
        "<speech speaker=\"host\">Hello. World.</speech>",
        "<speech speaker=\"host\">  Hello.\t\n World.  </speech>",
    );
    let episode = parse_episode(&padded).unwrap();
    let Node::Seq(container) = &episode.timeline else { panic!() };
    let Node::Speech(speech) = &container.children[0] else { panic!() };
    assert_eq!(speech.units[0].text, "Hello. World.");
}
```

- [ ] **Step 2: Add speech-rule behavior tests**

In `src/speech.rs` tests, add tests that parse `DOC`-style XML with:
1. `<priming><conflict a="CSU" b="CDU"/></priming>` and assert `Rules::compile(&episode)?.mode_for(...)` detects the conflict.
2. An invalid conflict regex `<conflict a="(" b="x"/>` and assert `Rules::compile(&episode)` returns an error containing `conflict pattern is invalid`.

- [ ] **Step 3: Run new tests and confirm current behavior passes/fails as expected**

Run: `cargo test --locked collapses_whitespace_runs_in_speech_text` (passes before refactor; guards rewrite). Run the new conflict tests: the invalid-pattern test fails to compile until `Rules` exists.

- [ ] **Step 4: Implement the refactors**

- Replace `normalize`'s per-call regex with:
```rust
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
```
- In `src/speech.rs`, compile pronunciation regexes and conflict regexes once per `prepare` call into `Rules<'a>`. Store borrowed replacements/interpret strings and owned `Regex` values in private `CompiledRule<'a>`/`CompiledConflict<'a>` enums/structs. `prepare` compiles once before its unit loop and uses `rules.pronounce`, `rules.mode_for`, `rules.split_conflicts`; delete `active_conflicts`/`has_conflict`/`split_conflicts` free functions. Keep the public `pronounce` wrapper compiling once per call for tests/callers.

- [ ] **Step 5: Verify and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```
Expected: all pass.

```bash
git add src/parse.rs src/speech.rs
git commit -m "Reuse compiled regexes across speech units"
```

---

### Task 4: Reuse one blocking HTTP client

**Files:**
- Modify: `src/tts/request.rs`

**Interfaces:**
- Produces: `fn shared_client() -> Result<&'static reqwest::blocking::Client>` backed by `static CLIENT: OnceLock<reqwest::blocking::Client>`.
- Consumes: existing `send`, `send_once`, `Wording`, headers.

- [ ] **Step 1: Add a client-reuse test**

In `src/tts/request.rs` tests, add:
```rust
#[test]
fn shared_client_is_reused() {
    let first = shared_client().unwrap();
    let second = shared_client().unwrap();
    assert!(std::ptr::eq(first, second));
}
```

- [ ] **Step 2: Run the test and confirm it fails to compile**

Run: `cargo test --locked shared_client_is_reused`
Expected: FAIL because `shared_client` does not exist.

- [ ] **Step 3: Implement shared client with per-request timeouts**

Add `use std::sync::OnceLock;`, the static `CLIENT`, and `shared_client()` building the client once with no default timeout. In `send`, build the request from `shared_client()?.post(url).timeout(Duration::from_secs(120))`; in `send_once`, use `.timeout(Duration::from_secs(300))`. Do not move auth or extra headers into the shared client; keep them on each `RequestBuilder`.

- [ ] **Step 4: Verify and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```
Expected: all pass.

```bash
git add src/tts/request.rs
git commit -m "Reuse the HTTP client across provider requests"
```

---

### Task 5: Remove global environment mutation from card tests

**Files:**
- Modify: `src/image/card.rs`
- Modify: `src/image.rs`

**Interfaces:**
- `card::generate_with(show: &Show, root: &Path, dir: &Path, duration: f64, force: bool, ffmpeg: &Path) -> Result<PathBuf>` (`pub(super)`), with existing `card::generate` calling it with `Path::new("ffmpeg")`.
- `image::generate_with(episode: &mut Episode, root: &Path, config: &tts::Config, duration: f64, force: bool, ffmpeg: &Path) -> Result<()>` (private), with `image::generate` calling it with `Path::new("ffmpeg")`.

- [ ] **Step 1: Thread the ffmpeg program path through card rendering**

In `src/image/card.rs`, add `generate_with` and make `render`/`convert` take `ffmpeg: &Path`; change `Command::new("ffmpeg")` in `convert` to `Command::new(ffmpeg)`. In `src/image.rs`, add private `generate_with` and pass `ffmpeg` only to `card::generate_with`; keep `pub fn generate(...)` signature unchanged.

- [ ] **Step 2: Rewrite the force/cache test without PATH or env vars**

In `src/image.rs`, replace `EnvGuard`, `which_ffmpeg`, and the stub's env-var log with a stub script whose only behavior is writing PNG bytes to the final argument:
```sh
#!/bin/sh
last=
for arg in "$@"; do last=$arg; done
printf '\211PNG\r\n\032\n' > "$last"
```
Bake no environment variables into the script. Call `generate_with(..., &script)` in the test. Assert: non-force keeps cached bytes `b"cached"`; force replaces them with bytes starting `\x89PNG`; no `.tmp.ppm` remains. Delete `EnvGuard`, `which_ffmpeg`, and the `TEST_LOCK` static/lock usage (the real-font test no longer needs it either).

- [ ] **Step 3: Verify no environment mutation remains in tests**

Run: `! rg -n "set_var|remove_var|EnvGuard|TEST_LOCK" src`
Expected: no matches.

- [ ] **Step 4: Run tests and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```
Expected: all pass.

```bash
git add src/image/card.rs src/image.rs
git commit -m "Make card tests independent of global environment"
```

---

### Task 6: Split oversized mix and encode functions

**Files:**
- Modify: `src/mix.rs`
- Modify: `src/encode.rs`

**Interfaces:**
- Produces in `src/mix.rs`:
  - `fn bus_sources(resolved: &Resolved, rate: u32, parts: &Path) -> Result<(Vec<Source>, Vec<Source>, Vec<Source>)>`
  - `fn combine_windows(voices: &[Option<PathBuf>], music: &[Option<PathBuf>], beds: &[Option<PathBuf>], windows: &[(f64, f64)], rate: u32, workers: usize, parts: &Path) -> Result<Vec<PathBuf>>`
  - `fn postprocess(programme: &Path, target: &Path, mix: &Mix, post: &Postproduction, rate: u32) -> Result<()>`
- Produces in `src/encode.rs`:
  - `fn input_args(episode: &Episode, output: &Output, mix_path: &Path, meta: Option<&Path>, root: &Path) -> (Vec<String>, bool, Option<usize>, Option<usize>)` returning args, whether a still image exists, cover index, metadata index.
  - `fn push_video_output(args: &mut Vec<String>, size: (u32, u32), duration: f64)`
  - `fn push_cover(args: &mut Vec<String>, index: usize)`
  - `fn push_audio_output(args: &mut Vec<String>, output: &Output, meta_index: Option<usize>)`

- [ ] **Step 1: Baseline existing behavior**

Run: `cargo test --locked`
Expected: PASS (this refactor relies on the existing suite as its safety net).

- [ ] **Step 2: Split `mix::mix`**

Move source construction into `bus_sources`, window combining into `combine_windows`, and the programme loudness/limiter/target pass into `postprocess`. Keep `TALKMASTER_KEEP_PARTS` cleanup in `mix` after `postprocess`. Preserve exact ffmpeg argument order and strings.

- [ ] **Step 3: Split `encode::encode_one`**

Move input/cover/metadata argument assembly into `input_args`, video filter/codec block into `push_video_output`, cover mapping block into `push_cover`, and audio codec/bitrate/channel/metadata block into `push_audio_output`. `encode_one` then composes those calls in the original order, appends `target`, runs ffmpeg, and reports errors unchanged.

- [ ] **Step 4: Verify and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --locked
```
Expected: all pass; `encode_one` and `mix` are below Clippy's 100-line pedantic threshold.

```bash
git add src/mix.rs src/encode.rs
git commit -m "Split oversized mix and encode functions"
```

---

### Task 7: Gate CI on warning-free Clippy

**Files:**
- Modify: `.github/workflows/test.yml`
- Modify: `.forgejo/workflows/test.yml`

**Interfaces:**
- Consumes: existing test workflow jobs.
- Produces: a Clippy step in both CI workflows that fails on any default warning.

- [ ] **Step 1: Add clippy component and step to GitHub workflow**

Add `with: components: clippy` to the `dtolnay/rust-toolchain@stable` step and add:
```yaml
      - run: cargo clippy --all-targets --all-features --locked -- -D warnings
```
before `cargo test --locked`.

- [ ] **Step 2: Mirror the change in Forgejo workflow**

Apply the same component and Clippy step to `.forgejo/workflows/test.yml`, preserving its existing action versions.

- [ ] **Step 3: Run the full final verification and commit**

Run:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
git diff --check
```
Expected: all pass, no output from `git diff --check`.

```bash
git add .github/workflows/test.yml .forgejo/workflows/test.yml
git commit -m "Fail CI on Clippy warnings"
```
