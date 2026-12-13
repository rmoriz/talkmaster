# Linux arm64 binary and multi-arch container image

Date: 2026-12-13
Status: proposed

## Intent

Two additions to the rolling release:

1. a Linux arm64 binary beside the x86_64 one, and
2. a multi-arch image at `ghcr.io/rmoriz/talkmaster` for `linux/amd64` and
   `linux/arm64`, built from those same binaries, with pinned static
   `ffmpeg`/`ffprobe` binaries and a card font inside.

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
   runs, `ffprobe` runs, and the pinned ffmpeg still lists `libx264` and
   `libmp3lame` encoders.
5. Only after that does `latest` get promoted to the verified manifest.
6. The image runs as uid 1000, `WORKDIR /work`, `ENTRYPOINT ["talkmaster"]`,
   and carries `LICENSE`, the pinned static ffmpeg/ffprobe, CA certificates,
   `fonts-dejavu-core`, and an ffmpeg source/license notice.
7. The README shows the `docker run` line, lists arm64, and documents the manual
   package-visibility and cleanup-access steps.
8. After promotion, untagged package versions older than seven days are
   deleted; `latest` and the images it references are never touched.
9. The image is materially smaller than the measured 740 MB apt build; the
   first local build's size is recorded in the README.

## Non-goals

- Recompiling Rust inside Docker; musl/static builds.
- Docker Hub, image signing, SBOMs, provenance attestations.
- Platforms beyond `linux/amd64` and `linux/arm64`.
- Pinning the base image by digest.
- Pruning old `sha-*` tags (they accumulate; only `latest` is advertised).
- Scheduled cleanup runs; untagged versions are pruned during the release
  workflow, which is when new ones appear.
- A custom minimal ffmpeg build, and hardware acceleration (a fully static
  binary cannot load drivers).

## Anti-goals

- `latest` pointing at an image that failed its smoke test.
- An image without the font the card renderer looks for
  (`/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf`).
- Running the container as root.
- Publishing from a branch other than `main`, or a container job that can
  overwrite release assets.
- Silently starting a trixie container with a 26.04 binary that needs newer
  glibc.
- Shipping Debian's full ffmpeg dependency tree (mesa, LLVM, flite — 432 MB
  measured) or an unpinned ffmpeg image.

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
- `ffmpeg` 9.1 and `ffprobe` come from `mwader/static-ffmpeg:9.1-1`, pinned to
  the index digest `sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138`;
  only `/ffmpeg` and `/ffprobe` are copied. That build is GPLv3
  (`--enable-gpl --enable-version3`, `libx264`, `libmp3lame`); the image carries
  a short source/license notice next to Debian's
  `/usr/share/common-licenses/GPL-3`.
- The static binaries are ~114 MB each; the image is expected around 350–400 MB
  uncompressed.
- apt installs only `ca-certificates` and `fonts-dejavu-core`; Debian's `ffmpeg`
  package is not used. `fonts-dejavu-core` provides the card font.
- The image build disables buildx provenance (`--provenance=false`); publishing
  attestations is a non-goal, and without the flag the index carries
  `unknown/unknown` entries that confuse `docker manifest inspect`.
- No image build cache; packaging is fast because nothing compiles.

## Approach

**Chosen: trixie slim with pinned static ffmpeg, a glibc preflight, and
promote-after-smoke.** The base stays small and its glibc predates the runner's,
so the preflight turns an invisible runtime failure into a red job before
anything is pushed. `ffmpeg`/`ffprobe` come from the digest-pinned
`mwader/static-ffmpeg` image instead of Debian's package, which removes the
432 MB mesa/LLVM/flite tree. The image is tagged `sha-<7>` first, smoke-tested,
and only then promoted to `latest`. A cleanup step removes untagged versions
older than seven days.

Rejected: Debian's ffmpeg package (740 MB image, measured); Ubuntu 26.04 as the
base (guaranteed glibc match, but a larger base); `linuxserver/ffmpeg` as the
base (glibc match, but s6 and a bigger image than copying two binaries); a
custom minimal ffmpeg build (smallest, but configure flags and build time are
maintenance); trixie without the preflight (can publish a broken `latest`).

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
--push -t …:sha-<7>` → smoke amd64 and arm64 (`--version`, `ffprobe -version`,
`libx264`/`libmp3lame` present, font present) → `docker buildx imagetools create
-t …:latest …:sha-<7>`.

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
- `apt-get install --no-install-recommends ca-certificates fonts-dejavu-core`,
  lists removed.
- `COPY --from=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0e… /ffmpeg` and
  `/ffprobe` to `/usr/local/bin/`.
- A short `FFMPEG.md` notice (version, build source, GPLv3, source URLs) next to
  the copied `LICENSE`.
- `COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster`.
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
used. Local: build the image from stub binaries for one platform and record
`docker image inspect --format '{{.Size}}'` in the README, plus run `ffmpeg
-version` and the two encoder greps inside it. Runtime: first a manual dispatch
with `cleanup_dry_run` on, then one with it off; then `docker run` on both
platforms and `docker manifest inspect ghcr.io/rmoriz/talkmaster:latest` for the
two entries. The suite is unchanged.

## Left to the builder

- Whether the preflight step installs `binutils` first or trusts the runner.
- Exact Dockerfile comment/formatting and step names.
- Whether the smoke also runs `ffmpeg -version`.

## Risks

- Debian trixie reaches end of regular support in 2028; the base tag moves with
  Debian's slim image regardless.
- The static ffmpeg image is a third-party artifact: the pin is an index digest,
  the build source is public, but updating it is a deliberate edit.
- Fully static ffmpeg cannot load hardware acceleration; talkmaster encodes in
  software, so this is not a loss.
- The two static binaries add ~228 MB uncompressed even though they replace the
  much larger apt tree.
- A glibc preflight pass does not prove every syscall path works; the smoke
  covers startup and dynamic loading only.
- ghcr packages default to private; a release is only useful once made public.
- `setup-qemu` makes the arm64 smoke run slow (minutes), acceptable per push.
- `sha-*` tags grow without bound until someone prunes them.
- The cleanup action is third-party; it deletes package versions and cannot be
  dry-run on a push. The manual dry-run dispatch and `exclude-tags: latest`
  limit the blast radius.
- Public packages downloaded more than 5,000 times cannot be deleted by GitHub
  policy; cleanup then reports them but cannot remove them.
