# Rolling Binary Releases Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every green push to `main` refreshes one `latest` GitHub release with `talkmaster` binaries for Linux, macOS (arm64 + x86_64), and Windows.

**Architecture:** One self-contained `.github/workflows/release.yml`: a test job on `ubuntu-26.04`, a four-entry build matrix that compiles, smoke-tests and archives a binary per target, and a single publish job that collects the archives, writes `SHA256SUMS`, and updates the `latest` release with the preinstalled `gh` CLI. No third-party release action, no per-commit releases.

**Tech Stack:** GitHub Actions, `dtolnay/rust-toolchain@stable`, `actions/checkout@v4`, `actions/upload-artifact@v4`, `actions/download-artifact@v4`, `gh`, `tar`, `Compress-Archive`.

**Spec:** `docs/superpowers/specs/2026-12-13-rolling-releases-design.md`

## Global Constraints

- Trigger: push to `main` and `workflow_dispatch`. Nothing else.
- Runner: `ubuntu-26.04` for test and publish (label exists; `ubuntu-latest` points there). Linux support floor is Ubuntu 26.04+.
- Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin` (cross on the arm64 runner), `x86_64-pc-windows-msvc`.
- Asset names: `talkmaster-linux-x86_64.tar.gz`, `talkmaster-macos-aarch64.tar.gz`, `talkmaster-macos-x86_64.tar.gz`, `talkmaster-windows-x86_64.zip`, `SHA256SUMS`.
- Archives contain the binary and `LICENSE` only.
- Only the `publish` job may write (`permissions: contents: write`); the workflow default is read.
- `concurrency: release-latest`, `cancel-in-progress: false`.
- Release assets never expire; intermediate artifacts use `retention-days: 1`. No delete/cleanup step.
- `ffmpeg`/`ffprobe` remain runtime dependencies; nothing is bundled.
- No new secrets. `GH_TOKEN` is `${{ github.token }}`.
- No third-party actions beyond the ones already used by `test.yml`.

## Review Focus

1. A matrix job must never touch the release API; only `publish` has write permission. Pinned by Task 1's `permissions` check.
2. A red test run must prevent publishing. Pinned by `build: needs: test` and `publish: needs: build`.
3. The archive must contain the binary that was built for that target, not the host's. Pinned by the `--target` build and the per-target `--version` smoke step.
4. A rerun must replace the five assets, never append or leave a stale one. Pinned by the exact names and `gh release upload --clobber`.
5. A missing artifact must fail the release instead of publishing a partial set. Pinned by `if-no-files-found: error` and `sha256sum` over the downloaded set.
6. The supported-system and ffmpeg facts must reach users in the release body and README. Pinned by Task 1's notes heredoc and Task 2.

---

### Task 1: The release workflow

**Files:**
- Create: `.github/workflows/release.yml`

**Interfaces:**
- Consumes: `Cargo.toml`, `Cargo.lock`, `LICENSE`, `src/main.rs` (the `--version` flag).
- Produces: the `latest` GitHub release and its five assets after the first run.

- [ ] **Step 1: Write the workflow**

Create `.github/workflows/release.yml` with exactly this content:

```yaml
name: release

on:
  push:
    branches: [main]
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: release-latest
  cancel-in-progress: false

env:
  CARGO_TERM_COLOR: always

jobs:
  test:
    runs-on: ubuntu-26.04
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - name: ffmpeg
        run: |
          sudo apt-get update -qq
          sudo apt-get install -y -qq --no-install-recommends ffmpeg
      - run: cargo test --locked

  build:
    needs: test
    runs-on: ${{ matrix.os }}
    strategy:
      fail-fast: false
      matrix:
        include:
          - os: ubuntu-26.04
            target: x86_64-unknown-linux-gnu
            name: linux-x86_64
          - os: macos-latest
            target: aarch64-apple-darwin
            name: macos-aarch64
          - os: macos-latest
            target: x86_64-apple-darwin
            name: macos-x86_64
          - os: windows-latest
            target: x86_64-pc-windows-msvc
            name: windows-x86_64
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          targets: ${{ matrix.target }}
      - name: build
        run: cargo build --release --locked --target ${{ matrix.target }}
      - name: smoke
        shell: bash
        run: |
          binary="target/${{ matrix.target }}/release/talkmaster"
          if [ "$RUNNER_OS" = "Windows" ]; then binary="$binary.exe"; fi
          "./$binary" --version
      - name: package
        if: runner.os != 'Windows'
        run: |
          mkdir -p stage
          cp "target/${{ matrix.target }}/release/talkmaster" stage/
          cp LICENSE stage/
          tar -czf "talkmaster-${{ matrix.name }}.tar.gz" -C stage .
      - name: package
        if: runner.os == 'Windows'
        shell: pwsh
        run: |
          New-Item -ItemType Directory -Force stage | Out-Null
          Copy-Item "target/${{ matrix.target }}/release/talkmaster.exe" stage/
          Copy-Item LICENSE stage/
          Compress-Archive -Path stage/* -DestinationPath "talkmaster-${{ matrix.name }}.zip"
      - uses: actions/upload-artifact@v4
        with:
          name: ${{ matrix.name }}
          path: talkmaster-*
          retention-days: 1
          if-no-files-found: error

  publish:
    needs: build
    runs-on: ubuntu-26.04
    permissions:
      contents: write
    env:
      GH_TOKEN: ${{ github.token }}
      GH_REPO: ${{ github.repository }}
    steps:
      - uses: actions/download-artifact@v4
        with:
          path: dist
          merge-multiple: true
      - name: checksums
        run: |
          cd dist
          sha256sum talkmaster-* > SHA256SUMS
          cat SHA256SUMS
      - name: notes
        run: |
          built_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
          cat > notes.md <<EOF
          # Latest build

          Rolling release, rebuilt from \`main\` on every green CI run.

          - Commit: \`$GITHUB_SHA\`
          - Built: $built_at
          - CI run: $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID

          ## Requirements

          \`ffmpeg\` and \`ffprobe\` must be on \`PATH\`. The Linux binary needs
          Ubuntu 26.04 or later. The macOS binaries are unsigned.

          ## Assets

          - \`talkmaster-linux-x86_64.tar.gz\`
          - \`talkmaster-macos-aarch64.tar.gz\`
          - \`talkmaster-macos-x86_64.tar.gz\`
          - \`talkmaster-windows-x86_64.zip\`
          - \`SHA256SUMS\`

          Verify with \`sha256sum -c SHA256SUMS\`.

          Source: $GITHUB_SERVER_URL/$GITHUB_REPOSITORY
          EOF
      - name: publish
        run: |
          if ! gh release view latest >/dev/null 2>&1; then
            gh release create latest --title "Latest build" --notes-file notes.md
          fi
          gh release upload latest dist/* --clobber
          gh release edit latest --notes-file notes.md --latest
```

The publish job has no checkout, so `GH_REPO` supplies the repository identity
that `gh` would otherwise read from `.git`.

- [ ] **Step 2: Lint the workflow**

Run: `actionlint .github/workflows/release.yml`
Expected: no output, exit 0.

If actionlint reports an unknown runner label, keep `ubuntu-26.04` anyway (the label exists in the runner-images table) and note the warning; any other finding is a defect.

- [ ] **Step 3: Check the publish commands against the local CLI**

Run: `grep -n -- '--clobber\|--notes-file\|--latest' .github/workflows/release.yml` and `gh release upload --help | grep -- --clobber`
Expected: both flag usages exist in `gh` 2.106 and in the file.

- [ ] **Step 4: Review the read/write split and the replace-not-append invariant**

Run: `grep -n 'permissions:\|contents:' .github/workflows/release.yml`
Expected: workflow-level `contents: read`, and `contents: write` only inside `publish`.

Run: `grep -c 'gh release upload latest dist/\* --clobber' .github/workflows/release.yml`
Expected: `1`.

- [ ] **Step 5: Commit**

```bash
git add .github/workflows/release.yml
git commit -m "Publish rolling binary releases from CI"
```

---

### Task 2: Document the binaries

**Files:**
- Modify: `README.md` (new `## Binaries` section after `## Requirements`)

**Interfaces:**
- Consumes: the asset names from Task 1.
- Produces: nothing.

- [ ] **Step 1: Add the section**

Insert after the `## Requirements` block and before `## Usage`:

```markdown
## Binaries

Every green CI run on `main` refreshes
[the latest release](https://github.com/rmoriz/talkmaster/releases/latest)
with prebuilt binaries:

- `talkmaster-linux-x86_64.tar.gz` — Ubuntu 26.04 or later
- `talkmaster-macos-aarch64.tar.gz` — Apple silicon
- `talkmaster-macos-x86_64.tar.gz` — Intel Macs (unsigned; Gatekeeper may block
  a browser download)
- `talkmaster-windows-x86_64.zip`

`ffmpeg` and `ffprobe` are still required at runtime. The archives are rebuilt
in place, so the release body names the commit they came from; `SHA256SUMS`
ships beside them.
```

- [ ] **Step 2: Verify**

Run: `grep -n 'talkmaster-linux-x86_64.tar.gz' README.md .github/workflows/release.yml`
Expected: the name appears in both files.

Run: `actionlint .github/workflows/release.yml`
Expected: still no output.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "Document the rolling binary releases"
```
