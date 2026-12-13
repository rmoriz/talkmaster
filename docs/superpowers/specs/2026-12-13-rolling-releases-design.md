# Rolling binary releases

Date: 2026-12-13
Status: revised 2026-12-13 — see "Revision: the tag is the anchor"

## Intent

Every push to `main` should refresh one persistent GitHub release, tagged
`latest`, with freshly built `talkmaster` binaries for Linux, macOS, and
Windows. There is no per-commit release history; the release and its current
assets stay forever.

## Goals

1. `.github/workflows/release.yml` runs on pushes to `main` and on manual
   dispatch.
2. A Linux test job (`cargo test --locked`, ffmpeg installed) gates the build,
   so a failing suite cannot ship.
3. A build matrix produces and smoke-tests (`talkmaster --version`):
   - `linux-x86_64` → `x86_64-unknown-linux-gnu`, `ubuntu-26.04`
   - `macos-aarch64` → `aarch64-apple-darwin`, `macos-latest` (Apple silicon)
   - `macos-x86_64` → `x86_64-apple-darwin`, cross-built on `macos-latest`
   - `windows-x86_64` → `x86_64-pc-windows-msvc`, `windows-latest`
4. Each target is packaged as `talkmaster-<os>-<arch>.tar.gz` (Unix) or
   `.zip` (Windows), containing the binary and `LICENSE`.
5. One publish job downloads every package, writes `SHA256SUMS`, and updates
   the `latest` release with the `gh` CLI, replacing assets in place.
6. The release body names the built commit, the date, the runtime dependency on
   `ffmpeg`/`ffprobe`, the Ubuntu 26.04+ floor, and the source URL.
7. Nothing expires: intermediate CI artifacts may expire, release assets may
   not.

## Non-goals

- Per-commit or semver releases, tags, or changelogs.
- Publishing to Forgejo/`git.moriz.net`; GitHub is the release home because CI
  runs there.
- Linux arm64, Windows arm64, or additional Linux distributions.
- Code signing, notarization, or bundling ffmpeg.
- Dependency or build caching; the crate builds quickly.

## Anti-goals

- A release from a branch other than `main`, or from a red test run.
- Several matrix jobs writing the same release concurrently; only the publish
  job touches it.
- Assets without checksums, or a stale asset surviving because an upload path
  changed name.
- A "latest" release that silently stops existing or is left as a draft.

## Constraints

- `ubuntu-26.04` is a current GitHub-hosted label (`ubuntu-latest` points at it
  now); `macos-latest` is macOS 26 arm64; `windows-latest` is Windows Server
  2025.
- A binary built on 26.04 links its glibc, so supported systems are Ubuntu
  26.04 and later. Older Ubuntu is out by decision.
- The x86_64 macOS build uses `rustup target add x86_64-apple-darwin` on the
  arm64 runner; Apple's toolchain cross-compiles it.
- `ffmpeg` and `ffprobe` must be on `PATH` at runtime; the archives are not
  self-contained.
- GPL-3.0-or-later: every archive carries `LICENSE`, the body links the source.
- Existing actions only: `actions/checkout@v4`, `dtolnay/rust-toolchain@stable`,
  `actions/upload-artifact@v4`, `actions/download-artifact@v4`; no third-party
  release action.
- `permissions: contents: write`, a single-flight concurrency group, and
  `workflow_dispatch` alongside the `main` trigger.
- Release asset names must not contain characters a shell glob would eat.

## Approach

**Chosen: one self-contained workflow with a central publish job.** Test, then
matrix build/package/smoke, then a single publish job using the preinstalled
`gh` CLI and `--clobber`. It cannot race itself, needs no extra secrets, and
keeps release mechanics in one readable file.

Rejected: a `workflow_run` gate on `test.yml` (saves a duplicate test run, but
indirection and missed dispatches); `softprops/action-gh-release` (third-party
action, and matrix uploads would still need the central publish job).

## Design

### Triggers and ordering

`on: push: branches: [main]` plus `workflow_dispatch`. `concurrency: group:
release-latest, cancel-in-progress: false` so two pushes queue instead of
interleaving. Jobs: `test` → `build` (matrix, `needs: test`) → `publish`
(`needs: build`).

### Build and package

Each matrix entry carries `os`, `target`, `name`, and `archive`. Steps: checkout,
toolchain with the target, build `--release --locked`, run
`target/<target>/release/talkmaster --version` (`talkmaster.exe` on Windows),
stage binary + `LICENSE`, then `tar -czf` or `Compress-Archive`, and upload the
package as an artifact named for the target (`retention-days: 1`).

### Publish

Download all artifacts with `merge-multiple: true` into `dist/`. Generate
`SHA256SUMS` with `sha256sum` over the packages. Render `notes.md` with the
commit SHA, run URL, date, supported platforms, the ffmpeg requirement, and the
checksum command. If `gh release view latest` succeeds, `gh release upload
latest dist/* --clobber`; otherwise `gh release create latest --verify-tag
--title "Latest build" --notes-file notes.md`. In both cases update the notes
and mark it latest (`gh release edit latest --notes-file notes.md --latest`).
Every `gh release` call addresses the release by tag name, so the tag has to
exist before the first of them — see the revision below.

### Revision: the tag is the anchor

The release broke in the way the anti-goal predicted, though not in the way the
first reading of it assumed: it existed as a draft whose pending tag was
`latest` but whose tag ref did not (`…/releases/tag/untagged-65ad…`). The public
URLs — `releases/latest`, `releases/tags/latest`, `releases/latest/download/…` —
and any unauthenticated API call answered 404, so the binaries were unreachable
for everyone but the owner.

`gh release view` was not the broken part. `shared.FetchRelease` runs two
lookups in parallel — REST by tag and GraphQL for a draft by its *pending* tag —
and returns whichever finds something, so `view` found the draft and the next
green run published it in place (`gh release edit latest --draft=false`). No
duplicate release was ever created; `gh release create` did not run in that run,
which the job log proves: `create` and `edit` each print the release URL
unconditionally, and the log holds exactly two of them, one per `edit`.

So the damage was unreachability plus a create path nobody had exercised, not
data loss. The cause is still the tag: it was treated as a by-product ("stays
where it was first created") while the public alias and every readable claim
depend on it. The fix makes the tag the first thing every run establishes:

1. New first step of `publish`, before the notes and the release calls: point
   `refs/tags/latest` at `$GITHUB_SHA` — `PATCH /repos/{owner}/{repo}/git/refs/tags/latest`
   with `force: true`, and `POST /repos/{owner}/{repo}/git/refs` when the tag
   does not exist (the `PATCH` answers 422 "Reference does not exist" in that
   case; the fallback is unconditional on a non-zero exit, so the distinction
   only matters to whoever reads the failure). Both through `gh api`, so it
   needs nothing but the `contents: write` the job already has.
2. The step then **asserts** that the tag names `$GITHUB_SHA` and fails
   otherwise. Printing the sha would leave the invariant to somebody reading the
   run log.
3. Everything after it stays as designed: `view` → create on miss → `upload
   --clobber` → `edit --notes-file --latest --draft=false --prerelease=false`.
   `create` now runs with `--verify-tag`, so a missing tag is an error instead
   of a release that invents its own. That branch remains **unexercised**: this
   repository always has a release for `view` to find, so only a fresh
   repository reaches it.
4. A new final `verify` step asks GitHub what it holds: the tag still names
   `$GITHUB_SHA`, the release resolved for `latest` is published with six
   assets, and `releases/latest/download/SHA256SUMS` downloads without a token.
   The tag moves before the assets are uploaded, so a publish that fails midway
   leaves the tag ahead of the release; this step turns that into a red run
   instead of a silent mismatch, and is the repair trigger — the next green run
   moves both.
5. A draft that is already stranded needs no repair of its own: `view` finds it
   by its pending tag and the next run publishes it where it lies.

The moving tag is deliberate and costs nothing: the release body already names
the commit, and the unchangeable per-commit channel is the container image's
`sha-<commit>` tag, not the release. Re-pointing a tag is not recorded by
GitHub, so the release notes remain the only place the built commit is
readable.

`created_at` on a release is not the time the release row was created: GitHub
reports the date of the tag object the release points at (for an annotated tag
its `tagger.date`). It therefore cannot be used to date an edit or a publish;
`published_at` and the job log are the evidence.

### Verification of the revision

After one green run: `gh api repos/{owner}/{repo}/releases/tags/latest` names a
published release; `curl -fsL …/releases/latest/download/SHA256SUMS` succeeds
without a token; `gh api repos/{owner}/{repo}/releases --jq 'length'` is still 1;
and `gh api repos/{owner}/{repo}/git/refs/tags/latest --jq .object.sha` names
the pushed `main` commit. (`git ls-remote --tags origin latest` would ask
Forgejo, which is not where the release lives.) The workflow's own `verify`
step checks the tag, the published release and the anonymous download on every
run.

### Documentation

README gains a "Binaries" paragraph: the releases URL, the supported systems
(Ubuntu 26.04+, macOS arm64/x86_64, Windows x86_64), the ffmpeg dependency, the
unsigned-binary warning, and `SHA256SUMS`.

## Verification

The workflow cannot be unit-tested. First run is a manual dispatch on `main`;
then check the release page for four packages plus `SHA256SUMS`, and run
`./talkmaster --version` from at least the local platform's archive. A second
dispatch must replace the same release, not create a new one.

## Left to the builder

- Exact YAML step names and shell quoting.
- Whether the notes file is written with a heredoc or `printf`.
- Whether the macOS x86_64 entry uses `macos-latest` or `macos-26-intel`
  (either is acceptable; the arm64 runner is the cheaper default).

## Risks

- `ubuntu-26.04` is new; if GitHub replaces the label, the build needs the new
  name. Pinning the version label is deliberate.
- Unsigned macOS binaries downloaded through a browser get quarantined and are
  blocked by Gatekeeper; `curl` and CI are unaffected. The README says so.
- A renamed asset would leave the old one behind under `--clobber`; the publish
  step uploads exactly five archives plus `SHA256SUMS`, and a rename is a
  deliberate edit. The `verify` step's asset count is what catches it.
- Release builds are not cached, so every push recompiles three platforms;
  acceptable for a crate this size.
