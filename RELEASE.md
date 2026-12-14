# Releasing rs-config

The two crates share a release version and ship from one annotated `vVERSION` tag:
`neotales-config` (`config/`) and `neotales-config-keepass` (`keepass/`).
Publishing runs from `.github/workflows/release.yml` using short-lived crates.io tokens
exchanged over OIDC. There is no `CARGO_REGISTRY_TOKEN` secret in this repository.

## The version rule

Set `version = "VERSION"` in both `config/Cargo.toml` and `keepass/Cargo.toml`,
update the sibling dependency in `keepass/Cargo.toml` to
`neotales-config = { version = "=VERSION", path = "../config", ... }`, and regenerate `Cargo.lock`
(e.g. `cargo check --locked --workspace --all-features` or `cargo update --workspace`).
Non-prerelease releases (`X.Y.Z` without `-` or `+`) must also resolve with zero prerelease
normal dependencies across the entire workspace graph.

## Preflight

Run the [locked workspace gates](AGENTS.md#checks), including `cargo audit --deny yanked --file Cargo.lock`,
`cargo deny --locked check`, the zero-prerelease normal dependency check, and the VaelJS policy
scripts. From a clean tree, verify packaging against the staged registry:

```sh
cargo package --workspace --locked
./eng/release/stage-gate gate \
  --record target/package/gate-record.json \
  --record-sha256-out target/package/gate-record.sha256
RECORD_SHA256=$(cat target/package/gate-record.sha256)
./eng/release/stage-gate preflight \
  --record target/package/gate-record.json \
  --expected-record-sha256 "$RECORD_SHA256" \
  --artifact-dir target/package
```

`cargo package --workspace --locked` stages `neotales-config` locally so
`neotales-config-keepass` is verified against the unreleased sibling version. Confirm that every
archive includes `README.md` and `LICENSE.md`, unpack `target/package/neotales-config-VERSION.crate`
into scoped scratch under `${NEOTALES_WORK_DIR:-$HOME/work}/tmp/rs-config/`, run
`cargo test --all-features` and `cargo test --doc --all-features` there, and remove the unpacked
directory.

On an unreleased version, `cargo publish -p neotales-config --dry-run --locked` succeeds, while
`cargo publish -p neotales-config-keepass --dry-run --locked` is expected to fail only because
`neotales-config =VERSION` is not in the crates.io index yet. Any compile or manifest error is a
real failure. The `stage-gate gate` gives the same guarantee without contacting crates.io for
resolution and records the artifact digests preflight will enforce.

Review, commit, and push the verified commit to `dev`. Create an annotated tag and push it:

```sh
SSH_AUTH_SOCK=/run/user/1000/ssh-agent.socket git push origin dev
git tag -a v0.1.0 -m "0.1.0"
SSH_AUTH_SOCK=/run/user/1000/ssh-agent.socket git push origin v0.1.0
```

## Tagged publish

When a `v*` tag is pushed, `release.yml` runs four jobs on pinned `ubuntu-24.04` runners:

1. **`version`** (no OIDC token, `contents: read`): checks out full history (`fetch-depth: 0`) without build cache (`use-cache: "false"`), verifies pinned workflow actions (`vjs .github/scripts/check-action-pins.vts`) and MSRV (`vjs .github/scripts/check-msrv.vts`), executes `vjs .github/scripts/check-release-tag.vts`, and on `push` to `refs/tags/v*` verifies tag provenance:
   - Exactly `neotales-config` and `neotales-config-keepass` are publishable workspace crates.
   - Both carry the identical non-prerelease version matching `vVERSION`.
   - `neotales-config-keepass` declares a normal dependency on `neotales-config` with `=VERSION`
     and the canonical workspace path.
   - `cargo metadata --locked --all-features --format-version 1` resolves zero prerelease versions
     in the normal dependency graph.
   - `refs/tags/vVERSION` is an annotated tag (`git cat-file -t` equals `tag`), not a lightweight
     tag, its target commit matches checkout `HEAD`, and it is an ancestor of `origin/dev`.
2. **`check`** (no OIDC token, `contents: read`): runs format, clippy (`--no-default-features` and
   `--all-features`), tests (`--no-default-features` and `--all-features`), doctests
   (`--no-default-features` and `--all-features`), rustdoc (`-D warnings`),
   `./eng/release/stage-gate gate` with a signed-digest record, `preflight` on
   `workflow_dispatch`, asserts that both packaged `.crate` archives contain
   `LICENSE.md` and `README.md`, records their SHA-256 digests (`config_sha256` and
   `keepass_sha256`) as job outputs, and runs standalone unpacked `neotales-config` tests and
   doctests.
3. **`security`** (no OIDC token, `contents: read`): runs `cargo audit --deny yanked --file Cargo.lock`
   and `cargo deny --locked check` on the exact tagged commit.
4. **`publish`**: requires `check`, `version`, and `security`, and runs **only** when
   `github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')`. A manual
   `workflow_dispatch` run, even on a release tag, is strictly a read-only verification run and
   never publishes.

The `publish` job sets `use-cache: "false"` so it never restores or saves Rust build caches and sets
no GitHub `environment` (matching crates.io trusted publisher settings with an empty environment).
Before exchanging the OIDC token, it runs `cargo package --workspace --locked --no-verify` (which
executes zero build scripts, proc macros, or test binaries) and verifies that the resulting `.crate`
archives match the exact `config_sha256` and `keepass_sha256` digests produced by `check`. Only
then does it request a short-lived token via `rust-lang/crates-io-auth-action`, and it publishes in
dependency order with `cargo publish -p ... --locked --no-verify` so zero dependency build scripts,
proc macros, or compiled test binaries execute while `CARGO_REGISTRY_TOKEN` is in scope:

1. `neotales-config`
2. `neotales-config-keepass` (retrying index propagation lag and 429 rate limits)

Workflow checks such as the annotated-tag and `origin/dev` ancestry gates are defense in depth.
GitHub server-side branch and tag rulesets (protecting `dev` and `v*` tags) and crates.io
trusted-publisher repository, workflow, and environment bindings are the authoritative server-side
enforcement controls.

## Historical first publish (`0.0.0-alpha.0`)

crates.io trusted publishing cannot create a brand-new crate. Both crates were bootstrapped at
`0.0.0-alpha.0` through `/home/dev/work/rs/publish.sh <dir>` (`config` first, then
`keepass`) and configured with Trusted Publishing Only mode on crates.io (owner `neotales`,
repository `rs-config`, workflow `release.yml`, empty environment). Do not run `publish.sh` for
these crates again; all releases from `0.1.0` onward publish from annotated `v*` tags.

## Recovering a partial release

Distinguish a registry `404` (version absent) from other HTTP failures. On HTTP `200` (either on
the pre-upload lookup or after an `"already uploaded"` response), the `publish` job parses the
crates.io JSON response and verifies both `.version.yanked == false` and
`.version.checksum == expected_sha256` before treating that crate version as already published. If
the version is yanked or its registry checksum differs from the verified `.crate` digest, the job
fails rather than continuing. Confirmed index propagation lag or `429` rate limits are retried.

If `neotales-config` succeeded and `neotales-config-keepass` failed, re-run the same tagged
workflow after fixing any registry configuration issue. Never delete, move, or reuse a tag after any
crate version has been published. If source or manifest changes are needed, bump the workspace
version and cut a new tag.

## What is not allowed

- `pull_request_target` and `workflow_run` must not be used anywhere in `.github/workflows/`.
- No long-lived `CARGO_REGISTRY_TOKEN` secret in GitHub Actions; only `id-token: write` OIDC.
- No publishing from a branch or `workflow_dispatch`; only a pushed `v*` tag triggers `publish`.
- No republishing, retagging, or `--allow-dirty` workarounds.

## Failure modes

| Symptom | Cause |
| --- | --- |
| `version` job fails on tag, version, or prerelease check | Manifest versions differ, tag does not match `vX.Y.Z`, sibling dependency is not `=X.Y.Z`, or a normal dependency is a prerelease. Delete the unpushed/unpublished tag, fix the commit, and re-tag. |
| `version` job fails on annotated tag or `origin/dev` ancestry check | Tag is lightweight rather than created with `git tag -a`, the tagged commit does not match `HEAD`, or it is not an ancestor of `origin/dev`. Merge/push the release commit to `dev` and recreate an annotated tag before publishing. |
| `check` job fails on archive content check | `LICENSE.md` or `README.md` is missing from one of the packaged `.crate` tarballs. Ensure both crate directories include `LICENSE.md` and `README.md` and re-verify `cargo package --workspace --locked --list`. |
| `security` job fails | New advisory, yanked crate in `Cargo.lock`, or `deny.toml` policy violation on the tagged commit. |
| `publish` job fails on deterministic digest check | `cargo package --workspace --locked --no-verify` produced a `.crate` SHA-256 that differs from `check`. Do not exchange OIDC or upload; inspect toolchain/working-tree differences. |
| `publish` job: OIDC exchange fails | Trusted publisher mismatch on crates.io (wrong repository, wrong workflow filename `release.yml`, or an environment name set on one side and not the other). |
| `publish` job: registry checksum or yank verification fails | Existing crate version on crates.io is yanked or its `.version.checksum` does not match the checked `.crate` SHA-256. Investigate the uploaded artifact and cut a new version rather than retagging. |
| `publish` job: keepass cannot select `neotales-config` | Index propagation lag after `neotales-config` upload. Retries automatically; if exhausted, confirm `neotales-config` is on crates.io and re-run the failed job. |
| `publish` job: version already uploaded | That version already exists on crates.io. Bump the workspace version and cut a new release. |
