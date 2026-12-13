# Linux arm64 binary and multi-arch container image

Date: 2026-12-13
Status: proposed

## Intent

Two additions to the rolling release:

1. a Linux arm64 binary beside the x86_64 one, and
2. a multi-arch image at `ghcr.io/rmoriz/talkmaster` for `linux/amd64` and
   `linux/arm64`, built from those same binaries, with `ffmpeg`, `ffprobe`, and
   a card font inside.

The image reuses the release binaries instead of compiling Rust again.

## Goals

1. The build matrix gains `linux-aarch64` on `ubuntu-26.04-arm`
   (`aarch64-unknown-linux-gnu`), with the same archive shape and smoke test.
2. A `container` job in `release.yml` (main only, `needs: build`) downloads the
   two Linux archives, stages them by Docker's `TARGETARCH`, and builds and
   pushes a multi-arch image tagged `sha-<7>`.
3. A GLIBC preflight fails the job before any push if either binary needs a
   version newer than Debian trixie's 2.41.
4. The image is smoke-tested on both platforms (QEMU for arm64): `--version`
   runs, `ffprobe` exists.
5. Only after that does `latest` get promoted to the verified manifest.
6. The image runs as uid 1000, `WORKDIR /work`, `ENTRYPOINT ["talkmaster"]`,
   and carries `LICENSE`, Debian's ffmpeg, CA certificates, and
   `fonts-dejavu-core`.
7. The README shows the `docker run` line, lists arm64, and documents the manual
   package-visibility and cleanup-access steps.
8. After promotion, untagged package versions older than seven days are
   deleted; `latest` and the images it references are never touched.

## Non-goals

- Recompiling Rust inside Docker; musl/static builds.
- Docker Hub, image signing, SBOMs, provenance attestations.
- Platforms beyond `linux/amd64` and `linux/arm64`.
- Pinning the base image by digest.
- Pruning old `sha-*` tags (they accumulate; only `latest` is advertised).
- Scheduled cleanup runs; untagged versions are pruned during the release
  workflow, which is when new ones appear.

## Anti-goals

- `latest` pointing at an image that failed its smoke test.
- An image without the font the card renderer looks for
  (`/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf`).
- Running the container as root.
- Publishing from a branch other than `main`, or a container job that can
  overwrite release assets.
- Silently starting a trixie container with a 26.04 binary that needs newer
  glibc.

## Constraints

- Ubuntu 26.04 has glibc 2.43; Debian 13 trixie has 2.41. The preflight reads
  the binaries' required `GLIBC_*` versions with `readelf` and refuses anything
  above 2.41.
- `ubuntu-26.04-arm` is a current hosted label (pending in actionlint's list,
  added to `actionlint.yaml`).
- New actions are the official Docker ones: `setup-qemu-action@v3`,
  `setup-buildx-action@v3`, `login-action@v3`, plus
  `dataaxiom/ghcr-cleanup-action@v1` for pruning. The cleanup action walks
  multi-arch indices, so deleting an untagged parent takes its platform
  children and never orphans `latest`.
- `packages: write` lives only on the `container` job; the workflow default
  stays `contents: read`.
- The image name is `ghcr.io/${{ github.repository }}`, lowercase.
- First push creates a private package; making it public is a one-time manual
  step in the GitHub package settings, and the cleanup action additionally
  needs the repository granted Admin under "Manage Actions access". The README
  says so.
- `ffmpeg` on Debian ships `/usr/bin/ffprobe`; `fonts-dejavu-core` provides the
  card font.
- The image build disables buildx provenance (`--provenance=false`); publishing
  attestations is a non-goal, and without the flag the index carries
  `unknown/unknown` entries that confuse `docker manifest inspect`.
- No image build cache; packaging is fast because nothing compiles.

## Approach

**Chosen: trixie slim plus a glibc preflight, with promote-after-smoke.** Debian
trixie is lean and its ffmpeg is current, but its glibc predates the runner's,
so the preflight turns an invisible runtime failure into a red job before
anything is pushed. The image is tagged `sha-<7>` first, smoke-tested, and only
then promoted to `latest`. A cleanup step against the package then removes
untagged versions older than seven days.

Rejected: Ubuntu 26.04 as the base (guaranteed glibc match, but a larger base
pulled from Ubuntu); trixie without the preflight (simplest YAML, but it can
publish a broken `latest`); building per platform and merging manifests by hand
(unneeded once the preflight and post-build smoke cover it).

## Design

### Release matrix

Add:

```yaml
- os: ubuntu-26.04-arm
  target: aarch64-unknown-linux-gnu
  name: linux-aarch64
```

The archive, smoke test, and upload steps are the existing ones. Release assets
become five: four platforms plus `SHA256SUMS`; the notes heredoc and README gain
`talkmaster-linux-aarch64.tar.gz`.

### Container job

Order: download artifacts → stage `image/linux-amd64/` and
`image/linux-arm64/` by extracting the archives → GLIBC preflight → QEMU/buildx
setup → ghcr login → `docker buildx build --platform linux/amd64,linux/arm64
--push -t …:sha-<7>` → smoke amd64 and arm64 (`--version`, and `ffprobe
-version` via `--entrypoint`) → `docker buildx imagetools create -t …:latest
…:sha-<7>`.

A failed smoke leaves only the unadvertised `sha-<7>` tag; `latest` keeps
pointing at the previous verified image.

### Cleanup

After promotion, `dataaxiom/ghcr-cleanup-action@v1` deletes untagged versions
older than seven days (`delete-untagged`, `older-than: 7 days`,
`exclude-tags: latest`, `validate: true`). A `workflow_dispatch` boolean
`cleanup_dry_run` is forwarded as `dry-run`, so the first cleanup can be
rehearsed without deleting. Tagged `sha-*` versions are deliberately kept.

### Dockerfile

Root `Dockerfile`, built with the staged directory as context:

- `FROM debian:trixie-slim`, `ARG TARGETARCH`, `ARG REVISION`.
- OCI labels: source, licenses, revision.
- `apt-get install --no-install-recommends ca-certificates ffmpeg
  fonts-dejavu-core`, lists removed.
- `COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster` and the
  license to `/usr/share/licenses/talkmaster/LICENSE`.
- `useradd --uid 1000`, own `/work`, `USER talkmaster`, `WORKDIR /work`,
  `ENTRYPOINT ["talkmaster"]`, `CMD ["--help"]`.

### GLIBC preflight

For each staged binary, take the highest `GLIBC_<version>` from
`readelf --version-info`, require it to be ≤ 2.41, and fail with the binary and
the version it needs. An empty result is a failure too.

### Documentation

README: arm64 archive, a `## Container` subsection with the two tags, the
`docker run --rm -v "$PWD:/work" -e OPENAI_API_KEY … ghcr.io/rmoriz/talkmaster
render episode.xml` shape, the public-package caveat, and that ffmpeg and the
font are included. The release body stays about the archives; the image is
documented where it cannot contradict a failed sibling job.

## Verification

Static: `actionlint` on the workflow; `docker buildx build --help` for the flags
used. Runtime: first a manual dispatch with `cleanup_dry_run` on, then one with
it off; then `docker run` on both platforms and `docker manifest inspect
ghcr.io/rmoriz/talkmaster:latest` for the two entries. The suite is unchanged.

## Left to the builder

- Whether the preflight step installs `binutils` first or trusts the runner.
- Exact Dockerfile comment/formatting and step names.
- Whether the smoke also runs `ffmpeg -version`.

## Risks

- Debian trixie reaches end of regular support in 2028; the base tag moves with
  Debian's slim image regardless.
- A glibc preflight pass does not prove every syscall path works; the smoke
  covers startup and dynamic loading only.
- ghcr packages default to private; a release is only useful once made public.
- `setup-qemu` makes the arm64 apt layer slow (minutes), acceptable per push.
- `sha-*` tags grow without bound until someone prunes them.
- The cleanup action is third-party; it deletes package versions and cannot be
  dry-run on a push. The manual dry-run dispatch and `exclude-tags: latest`
  limit the blast radius.
- Public packages downloaded more than 5,000 times cannot be deleted by GitHub
  policy; cleanup then reports them but cannot remove them.
