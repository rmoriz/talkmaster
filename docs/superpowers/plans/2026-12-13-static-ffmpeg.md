# Static FFmpeg in the Container Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace Debian's ffmpeg package in the image with the digest-pinned `mwader/static-ffmpeg` binaries, verify the codecs talkmaster needs, and record the resulting image size.

**Architecture:** `debian:trixie-slim` keeps the glibc preflight for talkmaster; apt now installs only `ca-certificates` and `fonts-dejavu-core`. `ffmpeg`/`ffprobe` are copied from `mwader/static-ffmpeg:9.1-1@sha256:52d9dd0e…`, with a short GPL notice. The smoke step gains encoder checks on both platforms.

**Tech Stack:** Docker multi-stage `COPY --from`, Debian apt, `docker buildx`, the existing release workflow.

**Spec:** `docs/superpowers/specs/2026-12-13-container-image-design.md`

## Global Constraints

- Pinned source: `mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138` (a multi-arch OCI index).
- Copy only `/ffmpeg` and `/ffprobe`; nothing else from that image.
- apt installs only `ca-certificates` and `fonts-dejavu-core`.
- The static build is GPLv3; the image carries a notice at `/usr/share/licenses/talkmaster/FFMPEG.md` pointing at the build source and `/usr/share/common-licenses/GPL-3`.
- Base, uid 1000, `/work`, entrypoint, preflight, tagging, promotion order, and cleanup are unchanged.
- `actionlint` stays clean.
- The smoke step must fail if `libx264` or `libmp3lame` is missing on either platform.
- The image size is measured locally and written into the README.

## Review Focus

1. The digest resolves for both platforms during `buildx`; a tag without the digest would drift. Pinned by the `COPY --from` reference in Task 1.
2. The codec smoke catches an ffmpeg build without GPL encoders. Pinned by the two greps in Task 1.
3. The static binaries need no base glibc; talkmaster still does, so the preflight stays. Pinned by leaving the preflight untouched.
4. The image is materially smaller and the size is not guessed. Pinned by Task 1's measured build and Task 2's README line.
5. The GPL notice exists inside the image. Pinned by Task 1's `test -f` check.

---

### Task 1: Swap the ffmpeg source and tighten the smoke

**Files:**
- Modify: `Dockerfile`
- Modify: `.github/workflows/release.yml` (smoke step)

**Interfaces:**
- Consumes: the staged `image/linux-<arch>/` layout and the existing smoke step.
- Produces: an image with static `ffmpeg`/`ffprobe`, a measured size, and codec checks.

- [ ] **Step 1: Rewrite the Dockerfile**

Replace the apt package list and the ffmpeg install; the final Dockerfile:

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
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 talkmaster \
    && mkdir -p /work \
    && chown talkmaster:talkmaster /work

COPY --from=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138 /ffmpeg /usr/local/bin/ffmpeg
COPY --from=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138 /ffprobe /usr/local/bin/ffprobe
COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster
COPY linux-${TARGETARCH}/LICENSE /usr/share/licenses/talkmaster/LICENSE

RUN chmod 0755 /usr/local/bin/talkmaster \
    && printf '%s\n' \
        'FFmpeg 9.1, static GPLv3 build from https://github.com/wader/static-ffmpeg' \
        'Image: mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138' \
        'FFmpeg source: https://ffmpeg.org/releases/ and the libraries listed in that build.' \
        'License: GPLv3; full text at /usr/share/common-licenses/GPL-3.' \
        > /usr/share/licenses/talkmaster/FFMPEG.md

USER talkmaster
WORKDIR /work
ENTRYPOINT ["talkmaster"]
CMD ["--help"]
```

- [ ] **Step 2: Add the encoder checks to the smoke step**

The smoke step becomes:

```yaml
      - name: smoke
        run: |
          tag="$IMAGE:sha-${GITHUB_SHA::7}"
          for platform in linux/amd64 linux/arm64; do
            docker run --rm --platform "$platform" "$tag" --version
            docker run --rm --platform "$platform" --entrypoint ffprobe "$tag" -version >/dev/null
            docker run --rm --platform "$platform" --entrypoint sh "$tag" -c '
              test -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf &&
              test -f /usr/share/licenses/talkmaster/FFMPEG.md &&
              ffmpeg -hide_banner -encoders 2>/dev/null | grep -q libx264 &&
              ffmpeg -hide_banner -encoders 2>/dev/null | grep -q libmp3lame
            '
          done
```

- [ ] **Step 3: Verify the workflow statically**

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

- [ ] **Step 4: Build locally and measure**

Run:

```bash
d="$TMPDIR/tm-static"; rm -rf "$d"; mkdir -p "$d/linux-arm64"
cp LICENSE "$d/linux-arm64/LICENSE"
printf '#!/bin/sh\necho talkmaster\n' > "$d/linux-arm64/talkmaster"
docker buildx build --platform linux/arm64 --load -t tm-static --file Dockerfile "$d"
docker image inspect tm-static --format '{{.Size}}' | awk '{printf "size %.1f MB\n", $1/1000000}'
docker run --rm --platform linux/arm64 --entrypoint ffmpeg tm-static -hide_banner -encoders | grep -E 'libx264|libmp3lame'
docker run --rm --platform linux/arm64 --entrypoint sh tm-static -c 'test -f /usr/share/licenses/talkmaster/FFMPEG.md && echo notice-ok'
```

Expected: a size well under the previous 740 MB (roughly 350–450 MB), both encoders listed, and `notice-ok`. Record the exact size for Task 2.

- [ ] **Step 5: Commit**

```bash
git add Dockerfile .github/workflows/release.yml
git commit -m "Use a pinned static ffmpeg in the container image"
```

---

### Task 2: Record the image size and the ffmpeg source

**Files:**
- Modify: `README.md` (`## Container` section)

**Interfaces:**
- Consumes: the measured size from Task 1.
- Produces: nothing.

- [ ] **Step 1: Update the Container section**

After the `docker run` block, add:

```markdown
The image is about <MEASURED> MB and contains a statically linked FFmpeg 9.1
(GPLv3), so no host packages are needed. The ffmpeg build and licence notice
live at `/usr/share/licenses/talkmaster/FFMPEG.md`.
```

Replace `<MEASURED>` with the Task 1 measurement, rounded to the nearest
10 MB.

- [ ] **Step 2: Verify**

Run: `grep -n 'statically linked FFmpeg\|FFMPEG.md' README.md`
Expected: both phrases present.

Run: `actionlint .github/workflows/release.yml`
Expected: no output.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "Record the container image size and ffmpeg source"
```
