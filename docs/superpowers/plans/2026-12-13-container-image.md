# Linux arm64 Binary and Multi-Arch Image Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a Linux arm64 release binary and a `linux/amd64` + `linux/arm64` container image at `ghcr.io/rmoriz/talkmaster`, built from those binaries with ffmpeg and the card font inside.

**Architecture:** The release matrix gains `ubuntu-26.04-arm`. A new `container` job downloads both Linux archives, extracts them into `image/linux-<dockerarch>/`, refuses binaries that need glibc newer than Debian trixie's 2.41, builds and pushes a multi-arch `sha-<7>` tag, smoke-tests both platforms, and only then promotes `latest`. The Dockerfile installs ffmpeg, ca-certificates, and DejaVu, copies the binary, and runs as uid 1000.

**Tech Stack:** GitHub Actions, `docker/setup-qemu-action@v3`, `docker/setup-buildx-action@v3`, `docker/login-action@v3`, `docker buildx`, `readelf`, `debian:trixie-slim`.

**Spec:** `docs/superpowers/specs/2026-12-13-container-image-design.md`

## Global Constraints

- Arm64 runner label is `ubuntu-26.04-arm`, target `aarch64-unknown-linux-gnu`, asset `talkmaster-linux-aarch64.tar.gz`.
- The container reuses the release archives; nothing compiles Rust inside Docker.
- Base image is `debian:trixie-slim` (glibc 2.41). A preflight refuses any binary whose highest `GLIBC_*` requirement exceeds 2.41.
- Image platforms: `linux/amd64`, `linux/arm64`. Docker arch names map from `linux-x86_64` → `amd64` and `linux-aarch64` → `arm64`.
- Tags: `sha-<7>` first, then `latest` only after both smoke tests pass.
- After promotion, `dataaxiom/ghcr-cleanup-action@v1` deletes untagged versions older than seven days, keeps `latest`, and validates the remaining multi-arch images. `workflow_dispatch` gains `cleanup_dry_run` (boolean, default false) forwarded as `dry-run`. Tagged `sha-*` versions are kept.
- The image installs `ffmpeg` (provides `ffprobe`), `ca-certificates`, `fonts-dejavu-core`; runs as uid 1000; `WORKDIR /work`; `ENTRYPOINT ["talkmaster"]`.
- `container` gets `permissions: { contents: read, packages: write }`; it never touches releases. `publish` keeps `contents: write` and no package permission.
- Both jobs run only on `main`.
- No third-party actions beyond the three official Docker ones and the cleanup action; no build cache.
- `actionlint` must stay clean; add `ubuntu-26.04-arm` to `.github/actionlint.yaml`.
- ghcr packages start private; making the package public stays a documented manual step.

## Review Focus

1. The glibc preflight must fail closed: an empty scan fails, and `GLIBC_PRIVATE` must not count as a version. Pinned in Task 2's comparison check.
2. `latest` must never move before both smoke tests pass. Pinned by the job order in Task 2 (build/smoke/promote as separate steps).
3. Nothing may be pushed when the preflight fails. Pinned by the preflight step preceding login/build.
4. The arch staging must not swap amd64/arm64. Pinned by the explicit `name`/`arch` pairs in Task 2.
5. The card font must exist at the path `src/image/card.rs` probes. Pinned by `fonts-dejavu-core` in the Dockerfile and Task 3's note.
6. The image must not run as root. Pinned by the Dockerfile's `USER talkmaster` and `chown`.
7. A missing Linux artifact must fail the container job. Pinned by `tar -xzf` failing and `if-no-files-found: error` in the build arms.
8. Cleanup must never delete `latest` or its platform children. Pinned by `exclude-tags: latest` and `delete-untagged` with no tag patterns.
9. The dry-run switch must default off on a push and be usable on a manual dispatch. Pinned by the `cleanup_dry_run` input default.

---

### Task 1: Linux arm64 in the release matrix

**Files:**
- Modify: `.github/workflows/release.yml` (matrix, notes assets)
- Modify: `.github/actionlint.yaml` (label)

**Interfaces:**
- Consumes: the existing matrix entry shape (`os`, `target`, `name`).
- Produces: `talkmaster-linux-aarch64.tar.gz` as a release asset.

- [ ] **Step 1: Add the matrix entry**

In `release.yml`, after the `linux-x86_64` entry:

```yaml
          - os: ubuntu-26.04-arm
            target: aarch64-unknown-linux-gnu
            name: linux-aarch64
```

- [ ] **Step 2: Add the asset to the release notes**

In the `notes` heredoc's asset list, after the x86_64 Linux line:

```text
          - \`talkmaster-linux-aarch64.tar.gz\`
```

- [ ] **Step 3: Teach actionlint the new label**

Append to `.github/actionlint.yaml`:

```yaml
    - ubuntu-26.04-arm
```

- [ ] **Step 4: Verify**

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

Run: `grep -n 'linux-aarch64\|ubuntu-26.04-arm' .github/workflows/release.yml .github/actionlint.yaml`
Expected: the matrix entry, the asset line, and the label entry are all present.

- [ ] **Step 5: Commit**

```bash
git add .github/workflows/release.yml .github/actionlint.yaml
git commit -m "Build the Linux arm64 release binary"
```

---

### Task 2: Dockerfile and the container job

**Files:**
- Create: `Dockerfile`
- Modify: `.github/workflows/release.yml` (new `container` job, one notes line)

**Interfaces:**
- Consumes: `talkmaster-linux-x86_64.tar.gz`, `talkmaster-linux-aarch64.tar.gz` from `build`.
- Produces: `ghcr.io/rmoriz/talkmaster:sha-<7>` and `:latest`, multi-arch.

- [ ] **Step 1: Write the Dockerfile**

```dockerfile
# syntax=docker/dockerfile:1
FROM debian:trixie-slim

ARG TARGETARCH
ARG REVISION=unknown

LABEL org.opencontainers.image.source="https://github.com/rmoriz/talkmaster"
LABEL org.opencontainers.image.licenses="GPL-3.0-or-later"
LABEL org.opencontainers.image.revision="${REVISION}"
LABEL org.opencontainers.image.title="talkmaster"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        ffmpeg \
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 talkmaster \
    && mkdir -p /work \
    && chown talkmaster:talkmaster /work

COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster
COPY linux-${TARGETARCH}/LICENSE /usr/share/licenses/talkmaster/LICENSE

RUN chmod 0755 /usr/local/bin/talkmaster

USER talkmaster
WORKDIR /work
ENTRYPOINT ["talkmaster"]
CMD ["--help"]
```

- [ ] **Step 2: Add the container job**

Append to `release.yml` after `publish`:

```yaml
  container:
    needs: build
    if: github.ref == 'refs/heads/main'
    runs-on: ubuntu-26.04
    permissions:
      contents: read
      packages: write
    env:
      IMAGE: ghcr.io/${{ github.repository }}
    steps:
      - uses: actions/checkout@v4
      - uses: actions/download-artifact@v4
        with:
          path: dist
          merge-multiple: true
      - name: stage
        run: |
          for pair in "linux-x86_64:amd64" "linux-aarch64:arm64"; do
            name=${pair%%:*}
            arch=${pair##*:}
            mkdir -p "image/linux-$arch"
            tar -xzf "dist/talkmaster-$name.tar.gz" -C "image/linux-$arch"
          done
      - name: glibc preflight
        run: |
          if ! command -v readelf >/dev/null; then
            sudo apt-get update -qq
            sudo apt-get install -y -qq --no-install-recommends binutils
          fi
          for binary in image/linux-amd64/talkmaster image/linux-arm64/talkmaster; do
            newest=$(readelf --version-info "$binary" | grep -o 'GLIBC_[0-9][0-9.]*' | cut -d_ -f2 | sort -Vu | tail -n 1)
            if [ -z "$newest" ]; then
              echo "keine GLIBC-Version in $binary gefunden"
              exit 1
            fi
            required=$(printf '%s\n2.41\n' "$newest" | sort -Vu | tail -n 1)
            if [ "$required" != "2.41" ]; then
              echo "$binary braucht GLIBC_$newest; debian:trixie-slim hat 2.41"
              exit 1
            fi
          done
      - uses: docker/setup-qemu-action@v3
      - uses: docker/setup-buildx-action@v3
      - uses: docker/login-action@v3
        with:
          registry: ghcr.io
          username: ${{ github.actor }}
          password: ${{ secrets.GITHUB_TOKEN }}
      - name: build
        run: |
          docker buildx build \
            --platform linux/amd64,linux/arm64 \
            --build-arg REVISION="$GITHUB_SHA" \
            --tag "$IMAGE:sha-${GITHUB_SHA::7}" \
            --push \
            --file Dockerfile \
            image
      - name: smoke
        run: |
          tag="$IMAGE:sha-${GITHUB_SHA::7}"
          docker run --rm --platform linux/amd64 "$tag" --version
          docker run --rm --platform linux/arm64 "$tag" --version
          docker run --rm --platform linux/amd64 --entrypoint ffprobe "$tag" -version
      - name: promote
        run: docker buildx imagetools create --tag "$IMAGE:latest" "$IMAGE:sha-${GITHUB_SHA::7}"
```

- [ ] **Step 3: Mention the image in the release notes**

In the `notes` heredoc, after the assets list and before the checksum line:

```text
          Container: \`ghcr.io/rmoriz/talkmaster:latest\`
```

- [ ] **Step 4: Verify the workflow**

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

- [ ] **Step 5: Verify the glibc comparison logic**

Run:

```bash
for v in 2.34 2.41 2.43; do printf '%s\n2.41\n' "$v" | sort -Vu | tail -n 1; done
printf 'Name: GLIBC_2.34\nName: GLIBC_PRIVATE\n' | grep -o 'GLIBC_[0-9][0-9.]*'
```

Expected: `2.41`, `2.41`, `2.43` (only the third exceeds the base) and just `GLIBC_2.34` from the grep (no empty match from `GLIBC_PRIVATE`).

- [ ] **Step 6: Check the Dockerfile statically**

Run:

```bash
mkdir -p /tmp/talkmaster-image/linux-amd64
cp LICENSE /tmp/talkmaster-image/linux-amd64/LICENSE
printf '#!/bin/sh\necho talkmaster\n' > /tmp/talkmaster-image/linux-amd64/talkmaster
docker buildx build --check --platform linux/amd64 --file Dockerfile /tmp/talkmaster-image
```

Expected: build check reports no errors. If the local Docker cannot run build checks, note it and rely on the first CI run.

- [ ] **Step 7: Commit**

```bash
git add Dockerfile .github/workflows/release.yml
git commit -m "Publish a multi-arch container image from the release binaries"
```

---

### Task 3: Prune untagged package versions

**Files:**
- Modify: `.github/workflows/release.yml` (dispatch input, cleanup step)

**Interfaces:**
- Consumes: the `container` job from Task 2 and its `IMAGE` env.
- Produces: deletion of untagged versions older than seven days, with `latest` protected.

- [ ] **Step 1: Add the dry-run input**

The workflow's trigger becomes:

```yaml
on:
  push:
    branches: [main]
  workflow_dispatch:
    inputs:
      cleanup_dry_run:
        description: Report what the image cleanup would delete
        type: boolean
        default: false
```

- [ ] **Step 2: Add the cleanup step**

At the end of the `container` job, after `promote`:

```yaml
      - name: prune untagged
        uses: dataaxiom/ghcr-cleanup-action@v1
        with:
          package: talkmaster
          delete-untagged: true
          exclude-tags: latest
          older-than: 7 days
          validate: true
          dry-run: ${{ inputs.cleanup_dry_run }}
```

On a push, `inputs.cleanup_dry_run` is empty and the action uses its `false`
default; on a manual dispatch, the checkbox decides.

- [ ] **Step 3: Verify**

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

Run: `grep -n 'cleanup_dry_run\|ghcr-cleanup-action\|delete-untagged\|exclude-tags\|older-than' .github/workflows/release.yml`
Expected: the input, the action, and all four options are present.

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/release.yml
git commit -m "Prune untagged container versions after each release"
```

---

### Task 4: Document the image, the arm64 binary, and cleanup

**Files:**
- Modify: `README.md` (Binaries list, new `## Container` section)

**Interfaces:**
- Consumes: the asset name from Task 1 and the tags from Task 2.
- Produces: nothing.

- [ ] **Step 1: Add the arm64 archive**

In the Binaries list, after the x86_64 Linux line:

```markdown
- `talkmaster-linux-aarch64.tar.gz` — Ubuntu 26.04 or later, arm64
```

- [ ] **Step 2: Add the container section**

After the Binaries section and before `## Usage`:

```markdown
## Container

Multi-arch images for `linux/amd64` and `linux/arm64` live at
`ghcr.io/rmoriz/talkmaster`. They carry `ffmpeg`, `ffprobe`, and the card font,
and run as uid 1000 with `/work` as the working directory:

```sh
docker run --rm -v "$PWD:/work" -e OPENAI_API_KEY \
  ghcr.io/rmoriz/talkmaster:latest render episode.xml
```

`latest` moves only after both architectures pass a smoke test; a `sha-<commit>`
tag pins one build. Untagged versions older than seven days are pruned after
each release. The package is private on first publish: make it public in the
package settings, and grant the repository Admin under "Manage Actions access"
so the cleanup can delete versions.
```

- [ ] **Step 3: Verify**

Run: `grep -n 'talkmaster-linux-aarch64.tar.gz\|ghcr.io/rmoriz/talkmaster\|Manage Actions access' README.md .github/workflows/release.yml`
Expected: the archive name and image name appear in both files, and the manual-access note is in the README.

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "Document the arm64 binary, the container image, and cleanup"
```
