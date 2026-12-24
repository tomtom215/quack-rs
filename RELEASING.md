# Releasing quack-rs

Release `quack-rs` and `quack-rs-tools` together at the same version. A release
PR prepares the tree. A separately authorized signed tag starts
[Release](.github/workflows/release.yml). Only the approved workflow publishes.

## Prerequisites

- Protect main with a required PR and the `CI passed` status check.
- In Settings → Rules → Rulesets, activate a tag ruleset covering
  `refs/tags/v*` with no exclusions. Restrict creation, updates and deletion.
  Review bypass actors individually and limit creation to release maintainers.
  Keep released refs immutable.
- In Settings → Environments → `crates-io`, require a reviewer. Select custom
  deployment branches and tags and allow exactly one **tag** pattern, `v*`.
- In each crate's crates.io settings verify Trusted Publishing for repository
  `tomtom215/quack-rs`, workflow `release.yml`, environment `crates-io`.
  Confirm ownership and both authorizations before tagging. The previous
  release's successful upload does not establish that the exchange works.
  Remove and revoke obsolete release tokens after checking their consumers.
  There is no stored-token fallback.
- Run `python3 scripts/check-release-controls.py` from the candidate tree.
  It reads public GitHub configuration. Stop on errors, including API
  failures. Review bypass actors and private publisher settings separately.
  CI exercises fixtures so configuration changes can be prepared by PR.

## Semantic versioning policy

quack-rs is pre-1.0, and Cargo treats the **leftmost non-zero component as the
major version**. For a `0.MINOR.PATCH` crate that means `0.16.1` is a compatible
update to `0.16.0`, while `0.17.0` is a new major line: a dependant written as
`quack-rs = "0.16"` picks up `0.16.1` automatically and never moves to `0.17`.
So the *minor* position — not the major — is where a breaking change goes.

| Change type | Version bump | Real examples |
|-------------|-------------|---------------|
| No public API change: bug fixes, dependency and security bumps, doc corrections, internal refactors | **PATCH** (0.16.0 → 0.16.1) | 0.12.1 (advisory bumps + clippy fixes), 0.7.1, 0.5.1 |
| New public API — backward compatible | **MINOR** (0.16.x → 0.17.0) | 0.13.0 (six new modules), 0.15.0 (`Value::as_blob`) |
| Removed or changed public API, trait incompatibility | **MINOR** (0.16.x → 0.17.0) | 0.16.0 (`read_uuid` `i128` → `u128`), 0.8.0 |
| Declaring the public API stable | **MAJOR** (0.x.y → 1.0.0) | Not yet used |

Breaking and additive changes share the minor position while the crate is
pre-1.0; that is Cargo's rule, not a shortcut. Mark breaking entries in
`CHANGELOG.md` with a bold **Breaking:** prefix so they are greppable, since the
version number alone no longer distinguishes them from additive ones.

**1.0.0 is a deliberate commitment, not an automatic consequence of a breaking
change.** Cutting it says the public API is stable and that future breakage will
require 2.0.0. Do not let a single incompatible change trigger it.

After 1.0.0 the ordinary semver rules apply: PATCH for fixes, MINOR for additive
API, MAJOR for breaking changes.

API compatibility is defined by all `pub` items in all modules, plus the
`quack_rs::prelude::*` glob export. Internal items (marked `pub(crate)`) are
not part of the public API.

The MSRV has not yet been raised on consumers, so there is no precedent to
follow: 0.13.0 *corrected* a `rust-version` that was already understated, and
0.16.0 *lowered* it. When a genuine raise does happen, treat it as breaking — it
can stop a dependant from building, which is what "breaking" means here — and so
give it a minor bump and a **Breaking:** entry.

Pre-release versions use the suffix convention `vX.Y.Z-alpha.N`,
`vX.Y.Z-beta.N`, or `vX.Y.Z-rc.N`.

---

## Step 1 — Verify the base

Start from current main. Check the exact SHA's CI and Coverage runs including
the Codecov upload. Review dependency scans, feature comparisons, real engine
tests, scaffold smoke tests and any skipped jobs. Check both package versions
on crates.io and confirm the proposed version and tag are unused.

## Step 2 — Record changes

Keep an empty Unreleased section and move its entries to a dated heading such
as `## [0.22.0] - 2026-12-24`. Update compare links and document migration,
backports, rollback limits and incompatible behavior. Use the intended UTC
tag date consistently in CHANGELOG.md, README.md and CITATION.cff. If it
changes, correct the metadata through review and repeat validation.

### Step 2b — Support window

Review [SECURITY.md](SECURITY.md), explicitly advise users on the previous
line and update the book's `MIN_RELEASE` in scripts/build-versioned-site.py.
Test routing before and after a stable tag. A new minor does not automatically
upgrade users of the previous minor.

## Step 3 — Update both packages

Set the workspace package version in Cargo.toml and the SDK dependency in
crates/quack-rs-tools/Cargo.toml. Refresh all committed locks and inspect the
diff for unrelated dependency changes.

```bash
for d in . examples/hello-ext fuzz book/doctest benches/engine; do
  (cd "$d" && cargo update --workspace) || exit 1
done
```

### Step 3b — Documentation and checks

Update README, citation, book and source examples for both crates. Check
stable and development URLs. Run from a clean committed candidate with the
project toolchains and test prerequisites installed.

```bash
set -euo pipefail
python3 scripts/check-release-metadata.py
python3 scripts/test-release-guards.py
bash scripts/check-matrix.sh
cargo test --locked --workspace
cargo publish --dry-run --workspace --locked
```

Repeat tests with cold and warm build directories. Exercise both unpacked
archives separately with locked dependencies. For an unpublished SDK use a
checksum-verified local registry visible to nested Cargo processes too.
Verify both archive hashes repeat with the same compiler and source commit.

## Step 4 — Review and merge

Require the release PR's CI and coverage to pass. Inspect the final diff,
migration guidance and deployment controls. After merge repeat the checks
on the exact main commit, including deployed development docs and stable
routing. Record the approved SHA and version. Stop if either has changed.

## Step 5 — Create a signed git tag

Only after separate release authorization, set V to the approved version
without v and SHA to the full reviewed commit ID. Use a signing key registered
with GitHub. Configure allowed signers locally for SSH signatures.

```bash
set -euo pipefail
git fetch origin main --tags
test "$(git rev-parse HEAD)" = "$SHA"
test -z "$(git status --porcelain)"
git merge-base --is-ancestor "$SHA" origin/main
python3 scripts/check-release-controls.py
git tag -s "v$V" "$SHA" -m "quack-rs v$V"
git verify-tag "v$V"
test "$(git rev-parse "v$V^{commit}")" = "$SHA"
git push origin "refs/tags/v$V"
```

## Steps 6–8 — Validate, approve and review

1. Match the remote tag, GitHub-verified signature, signing identity and
   workflow SHA to the approval. Validate checks protection, ancestry,
   version and metadata. Wait for the full reusable CI gate and packaging.
2. Inspect both archives, SHA256SUMS and provenance. Recheck environment
   restrictions and both publisher settings before approving `crates-io`.
3. Publish checks the compiler and both repackaged hashes before requesting
   a short-lived credential. It uploads the SDK first, then tools and checks
   both downloads. Inspect the resulting GitHub release and changelog notes.

## Step 9 — Post-release verification

From a fresh directory with V and SHA still set, verify the attached files,
provenance, registry bytes and both docs.rs builds. Allow for propagation
and investigate failures before announcing success.

```bash
set -euo pipefail
repo=tomtom215/quack-rs
gh release download "v$V" --repo "$repo"
sha256sum -c SHA256SUMS
for pkg in quack-rs quack-rs-tools; do
  file="$pkg-$V.crate"
  gh attestation verify "$file" --repo "$repo" --source-digest "$SHA"
  curl -fsSL "https://static.crates.io/crates/$pkg/$file" -o "registry-$file"
  cmp "$file" "registry-$file"
  curl -fsSL "https://docs.rs/crate/$pkg/$V/status.json" |
    jq -e --arg v "$V" '.version == $v and .doc_status == true'
done
curl -fsSL https://quack-rs.com/versions.json | jq .
```

Verify the stable docs dispatch on main. Check the newest stable book at
`/`, each supported line at `/vX.Y/`, and main at `/dev/` including the API.
Pre-releases use the same approvals and are marked as such on GitHub.
They skip the stable book dispatch and must leave stable routing unchanged.

## Hotfix releases

Branch from the affected tag. Review through a PR and preserve the hotfix
tip as an ancestor of main via a merge commit. Keep newer main metadata
intact and include the hotfix changelog. Verify the hotfix tip's own CI,
controls and workflow before signing that exact tip. Older workflows may
need the current safeguards backported first. A squash does not preserve
the original tip's ancestry.

## Troubleshooting

Stop on failed checks, signature discrepancies, dependency findings, token
exchange errors or mismatched archives. Investigate the cause before retrying.
For a partial upload record both registry states and compare every existing
archive with the attested bytes before resuming the same workflow. Never
replace a tag or overwrite published bytes. If a correction requires new
source, prepare a new version. Coordinate any yank with maintainers and
advise affected users. Reverting code cannot undo prior database writes.
