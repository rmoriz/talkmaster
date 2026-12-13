# Release Tag Anchor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the rolling `latest` release addressable again by establishing its tag before any `gh release` call, and remove the stranded draft that the old code left behind.

**Architecture:** The `publish` job gains one step at its top that points `refs/tags/latest` at `$GITHUB_SHA` through `gh api` (PATCH, then POST on 404). The existing `view`/`create`/`upload`/`edit` calls keep working, but `view` can now only miss on a repository with no release at all, and `create` runs with `--verify-tag` so it never invents a tag of its own. The orphan draft is deleted once, by ID, after a run has proven the new path produces a published release.

**Tech Stack:** GitHub Actions, `gh` CLI (`gh api`, `gh release`), `actionlint`.

**Spec:** `docs/superpowers/specs/2026-12-13-rolling-releases-design.md` (section "Revision: the tag is the anchor")

## Global Constraints

- The release is addressed by the tag name `latest` everywhere; the tag lives at `refs/tags/latest` and is re-pointed to `$GITHUB_SHA` on every run.
- `publish` keeps `permissions: { contents: write }`, `GH_TOKEN: ${{ github.token }}`, `GH_REPO: ${{ github.repository }}`, `if: github.ref == 'refs/heads/main'`, `needs: build`.
- Concurrency stays `group: release-latest`, `cancel-in-progress: false`.
- No new actions. `gh api`, `gh release`, and `gh` only.
- No per-build release history: assets are replaced with `--clobber`, the release count stays 1.
- `actionlint .github/workflows/release.yml` must stay clean.
- The stranded draft is `draft=true` with no tag (`…/releases/tag/untagged-65ad6c333d59fdcee607`); it is deleted by release ID, never by name.

## Review Focus

1. A red build must not move the tag — `publish` runs only after `build` succeeds and only on `refs/heads/main`. Pinned by Task 1 Step 4 and Task 2 Step 2.
2. The tag must name the commit the notes claim — the anchor step uses `$GITHUB_SHA`, not the branch head. Pinned by Task 2 Step 5.
3. Everything after the anchor must resolve through the tag — `create` uses `--verify-tag`, so a missing tag is an error, not a second release. Pinned by Task 1 Step 2 and Task 2 Step 4.
4. Assets must be replaced, never accumulated — five archives plus `SHA256SUMS` under `--clobber`. Pinned by Task 2 Step 4.
5. The release must be reachable without a token — a draft answers 404 to the public. Pinned by Task 2 Step 4's unauthenticated `curl`.
6. Deleting the orphan must not delete the new release — deletion is by the draft's own ID. Pinned by Task 3 Step 1 (list, ID) and Step 3 (`set -e` count check).

---

### Task 1: Anchor the tag in the publish job

**Files:**
- Modify: `.github/workflows/release.yml:99-149` (the `publish` job's steps)

**Interfaces:**
- Consumes: `$GITHUB_SHA`, `$GITHUB_REPOSITORY`, `GH_TOKEN`, the `contents: write` permission the job already has.
- Produces: a step named `anchor tag` that leaves `refs/tags/latest` at `$GITHUB_SHA`; a `publish` step whose `create` branch passes `--verify-tag`.

- [ ] **Step 1: Add the anchor step as the first step of `publish`**

Insert before `- uses: actions/download-artifact@v8` (the published tag must exist before any release call, and a failure here should stop the job before assets are staged):

```yaml
      - name: anchor tag
        run: |
          if ! gh api --method PATCH "repos/{owner}/{repo}/git/refs/tags/latest" \
               -f sha="$GITHUB_SHA" -F force=true >/dev/null 2>&1; then
            gh api --method POST "repos/{owner}/{repo}/git/refs" \
              -f ref=refs/tags/latest -f sha="$GITHUB_SHA" >/dev/null
          fi
          gh api "repos/{owner}/{repo}/git/refs/tags/latest" --jq '.object.sha'
```

`{owner}/{repo}` is substituted from `GH_REPO`, which the job already sets. The `PATCH` body carries `sha` and `force: true` (`-F` sends a real boolean); a repository with no such tag answers 404, which is what the `POST` covers. The final `--jq` line prints the sha that now sits on the tag, so the run log shows what the release will claim.

- [ ] **Step 2: Make the create branch require the tag**

In the `publish` step, change the `create` line so a missing tag fails the job instead of silently producing an untagged draft:

```yaml
          if ! gh release view latest >/dev/null 2>&1; then
            gh release create latest --verify-tag --title "Latest build" --notes-file notes.md
          fi
          gh release edit latest --draft=false --prerelease=false
          gh release upload latest dist/talkmaster-* dist/SHA256SUMS --clobber
          gh release edit latest --notes-file notes.md --latest
```

Everything else in that step is unchanged: `--clobber` replaces the five archives and `SHA256SUMS`, and the two `edit` calls publish and mark the release.

- [ ] **Step 3: Lint the workflow**

Run: `actionlint .github/workflows/release.yml`
Expected: no output, exit 0. (`actionlint` rejects an unknown flag or a malformed `run:` block; it does not check `gh` arguments.)

- [ ] **Step 4: Check the job still says what it does**

Run: `git diff .github/workflows/release.yml`
Expected: exactly one added step plus the `--verify-tag` flag; no change to `needs`, `if`, `permissions`, `env`, `concurrency`, or any other job.

- [ ] **Step 5: Commit**

```bash
git add .github/workflows/release.yml docs/superpowers/specs/2026-12-13-rolling-releases-design.md docs/superpowers/plans/2026-12-13-release-tag-anchor.md
git commit -m "Anchor the latest tag before the release calls"
```

The commit message body states the failure it prevents: the release is resolved through its tag, so a missing tag makes `gh release view` fail and the create branch builds a duplicate.

### Task 2: Push and prove the new path on a real run

**Files:**
- None. This task is verification against GitHub.

**Interfaces:**
- Consumes: the workflow from Task 1, pushed to `main`.
- Produces: a published `latest` release whose tag points at the pushed commit; the knowledge needed for Task 3's deletion.

- [ ] **Step 1: Push**

```bash
git push origin main
```

- [ ] **Step 2: Wait for the run to finish green**

Run: `GH_HOST=github.com gh run list -R rmoriz/talkmaster --workflow release.yml --limit 1 --json databaseId,headSha,status,conclusion --jq '.[0]'`
Expected: `status: completed`, `conclusion: success`, `headSha` equal to `git rev-parse HEAD`. If the run is red, stop: Task 3 must not delete anything while the replacement is unproven.

- [ ] **Step 3: The tag names the built commit**

Run: `git ls-remote --tags origin latest` (against the Forgejo remote this prints nothing, which is expected — the release lives on GitHub); use
`GH_HOST=github.com gh api repos/rmoriz/talkmaster/git/refs/tags/latest --jq .object.sha` instead.
Expected: the sha printed by `git rev-parse HEAD`.

- [ ] **Step 4: The release is published, single, and complete**

Run:

```sh
GH_HOST=github.com gh api repos/rmoriz/talkmaster/releases --jq '.[] | "\(.id) \(.tag_name) draft=\(.draft) pre=\(.prerelease) assets=\(.assets|length)"'
curl -fsSL https://github.com/rmoriz/talkmaster/releases/latest/download/SHA256SUMS
```

Expected: one published entry `latest draft=false pre=false assets=6`, and the checksum file downloads **without** a token — that is the property the draft broke. The orphan draft from before Task 1 may still be listed; it is Task 3's job.

- [ ] **Step 5: The notes name the commit the tag names**

Run: `GH_HOST=github.com gh api repos/rmoriz/talkmaster/releases/tags/latest --jq .body | grep 'Commit:'`
Expected: the same sha as Step 3.

### Task 3: Remove the stranded draft

**Files:**
- None. This task is a one-time GitHub mutation plus verification.

**Interfaces:**
- Consumes: the release list and IDs from Task 2 Step 4, and Task 2's proven replacement.
- Produces: exactly one release in the repository.

- [ ] **Step 1: Name the draft by ID, not by tag**

Run: `GH_HOST=github.com gh api repos/rmoriz/talkmaster/releases --jq '.[] | select(.draft) | "\(.id) \(.html_url) assets=\(.assets|length)"'`
Expected: one line whose URL contains `untagged-`; note the ID. If it prints a `latest` entry (a published release that is also a draft), stop and report: the assumption behind this task is wrong.

- [ ] **Step 2: Delete it**

```sh
GH_HOST=github.com gh api --method DELETE repos/rmoriz/talkmaster/releases/<ID>
```

Expected: exit 0, no output.

- [ ] **Step 3: One release remains, and it is the live one**

Run:

```sh
set -e
count=$(GH_HOST=github.com gh api repos/rmoriz/talkmaster/releases --jq 'length')
test "$count" -eq 1
GH_HOST=github.com gh api repos/rmoriz/talkmaster/releases --jq '.[0] | "\(.tag_name) draft=\(.draft) assets=\(.assets|length)"'
```

Expected: `latest draft=false assets=6`, and the `test` passes. Asset count 6 (five archives plus `SHA256SUMS`) proves the deletion took the orphan's assets and left the live release intact.
